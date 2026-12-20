import { FileSource } from "./projectFileSource";
import { useContext, useLayoutEffect, useRef, useState, type RefObject } from "react";
import { api } from "../../api";
import type { ProjectFilePreview } from "../../types";

type PreviewState = {
  preview: ProjectFilePreview | null;
  changed: boolean;
  error: string | null;
  recovered: boolean;
  loading: boolean;
  hasRead: boolean;
};

const initial: PreviewState = {
  preview: null, changed: false, error: null, recovered: false, loading: true, hasRead: false,
};

export function useProjectFilePreview(projectId: string, rootId: string, path: string[], reader: RefObject<HTMLElement>) {
  const reads = useContext(FileSource);
  const [state, setState] = useState(initial);
  const reload = useRef<(beforePublish?: () => void) => void>(() => {});
  // Two jumps to the same pathname can have distinct arrays and reading positions.
  const pathKey = JSON.stringify(path);

  useLayoutEffect(() => {
    let current = true;
    let generation = 0;
    let loadedRevision: string | null = null;
    let reading = false;
    let activeProbe: number | null = null;
    let queuedFocus = false;
    const load = async (beforePublish?: () => void) => {
      const request = ++generation;
      reading = true;
      queuedFocus = false;
      setState(previous => ({ ...previous, loading: true }));
      try {
        const preview = await (reads ?? api).readProjectFile(projectId, rootId, path);
        if (!current || generation !== request) return;
        beforePublish?.();
        loadedRevision = preview.revision;
        setState({ preview, changed: false, error: null, recovered: false, loading: false, hasRead: true });
      } catch (reason) {
        if (!current || generation !== request) return;
        loadedRevision = null;
        setState(previous => ({ ...previous, preview: null, changed: false, recovered: false, error: String(reason), loading: false }));
      } finally {
        if (generation === request) reading = false;
      }
    };

    const check = async (onFocus = false) => {
      const element = reader.current;
      if (reading || document.hidden || !element || element.closest("[hidden]") || element.checkVisibility?.() === false) return;
      const request = generation;
      if (activeProbe === request) {
        queuedFocus ||= onFocus;
        return;
      }
      activeProbe = request;
      try {
        const revision = await api.getProjectFileRevision(projectId, rootId, path);
        if (!current || generation !== request) return;
        const changed = loadedRevision !== null && loadedRevision !== revision;
        // A path that disappeared or went out of scope needs an explicit new read.
        const recovered = loadedRevision === null;
        setState(previous => previous.changed === changed && previous.recovered === recovered && previous.error === null
          ? previous : { ...previous, changed, recovered, error: null });
      } catch (reason) {
        if (!current || generation !== request) return;
        loadedRevision = null;
        const error = String(reason);
        setState(previous => previous.error === error && !previous.recovered && previous.preview === null
          ? previous : { ...previous, preview: null, changed: false, recovered: false, error });
      } finally {
        if (activeProbe === request) {
          activeProbe = null;
          if (current && generation === request && queuedFocus) {
            queuedFocus = false;
            void check();
          }
        }
      }
    };

    setState(initial);
    reload.current = load;
    void load();
    if (reads) return () => { current = false; };
    const interval = window.setInterval(check, 5000);
    const onFocus = () => { void check(true); };
    window.addEventListener("focus", onFocus);
    document.addEventListener("visibilitychange", onFocus);
    return () => {
      current = false;
      window.clearInterval(interval);
      window.removeEventListener("focus", onFocus);
      document.removeEventListener("visibilitychange", onFocus);
    };
    // The key compares path components by value instead of array identity.
  }, [projectId, rootId, pathKey, reader, reads]);

  return { ...state, reload: (beforePublish?: () => void) => reload.current(beforePublish) };
}
