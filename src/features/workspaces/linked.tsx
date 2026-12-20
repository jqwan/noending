import { createContext, useContext, useEffect, useMemo, useState, type ReactNode } from "react";
import type { Agent, MobileApi, Project, Session, Status, Task } from "../../mobile/contracts";
import { MobileError } from "../../mobile/contracts";
import { resetMemory, type WorkspaceMemory } from "../../mobile/MobileApp";
import { createPortal } from "react-dom";
import type { Connection } from "./clients";
import { useDeviceTones } from "./deviceTones";
import "./linked.css";

export type Source = { origin: string; name: string; api: MobileApi; memory: WorkspaceMemory };
type Directory = { sessions: Session[]; projects: Project[]; agents: Agent[]; tasks: Task[] };
export type LinkedSource = Source & Directory & { state: Connection; tone?: number; grant?: string; access?: Status; onGrantChange?: (expectedGrant?: string) => void; refresh?: () => void };
const empty: Directory = { sessions: [], projects: [], agents: [], tasks: [] };
const RequestResume = createContext<((enabled: boolean) => void) | null>(null);
export function useLinkedResumeFilter(enabled: boolean) {
  const request = useContext(RequestResume);
  useEffect(() => {
    if (!enabled || !request) return;
    request(true);
    return () => request(false);
  }, [enabled, request]);
}
const Linked = createContext<LinkedSource[]>([]);
export const useLinked = () => useContext(Linked);
export const linkedKey = (origin: string, id: string) => JSON.stringify([origin, id]);

// The same mark is used for group headers, flat rows and board results.
export function DeviceMark({ name, origin }: { name: string; origin?: string; compact?: boolean }) {
  const sources = useLinked();
  // Personal mail can carry just a display name. Never pick the first of several matches.
  const matches = sources.filter(source => {
    if (origin) return source.origin === origin;
    const host = source.origin.slice("https://".length);
    return source.name === name || host === name || host.split(".")[0] === name;
  });
  const source = matches.length === 1 ? matches[0] : undefined;
  const offline = source?.state === "offline";
  const label = "来自 " + name;
  const address = source?.origin ?? origin;
  const hint = [label, address, offline ? "暂时离线" : undefined].filter(Boolean).join(" · ");
  return <span className="linked-mark" role="img" data-tone={source?.tone} data-offline={offline || undefined}
    data-device={hint} title={hint} aria-label={label}>
    <svg viewBox="0 0 20 20" width="13" height="13" fill="none" aria-hidden="true">
      <g stroke="currentColor" strokeWidth="1.5" strokeLinejoin="round">
        <path d="M3.6 10V4.2c0-1 .7-1.7 1.7-1.7h9.4c1 0 1.7.7 1.7 1.7V10"/>
        <path d="M1.5 10h17v.9a2.1 2.1 0 0 1-2.1 2.1H3.6a2.1 2.1 0 0 1-2.1-2.1Z"/>
      </g>
      <g fill="currentColor"><circle cx="10" cy="15.4" r=".85"/><circle cx="10" cy="18" r=".85"/>
        <circle cx="6.7" cy="18" r=".85"/><circle cx="13.3" cy="18" r=".85"/></g>
    </svg>
  </span>;
}

// One keyboard tooltip for the window. A mark never adds a tab stop to a row.
function DeviceFocusHint() {
  const [hint, setHint] = useState<{ text: string; top: number; left: number }>();
  useEffect(() => {
    const hide = () => setHint(undefined);
    function show(event: FocusEvent) {
      const target = event.target;
      if (!(target instanceof HTMLElement) || !target.matches(":focus-visible")) return;
      const icon = target.querySelector<HTMLElement>(".linked-mark") ??
        target.closest(".sidebar-recent-item, .mailbox-message-item")?.querySelector<HTMLElement>(".linked-mark");
      if (!icon?.dataset.device) return;
      const rect = icon.getBoundingClientRect();
      setHint({ text: icon.dataset.device, top: rect.bottom + 32 > innerHeight ? rect.top - 32 : rect.bottom + 5,
        left: Math.max(8, Math.min(rect.left - 5, innerWidth - 210)) });
    }
    document.addEventListener("focusin", show);
    document.addEventListener("focusout", hide);
    document.addEventListener("scroll", hide, true);
    document.addEventListener("keydown", hide);
    return () => {
      document.removeEventListener("focusin", show);
      document.removeEventListener("focusout", hide);
      document.removeEventListener("scroll", hide, true);
      document.removeEventListener("keydown", hide);
    };
  }, []);
  return hint ? createPortal(<span aria-hidden="true" className="device-focus-hint"
    style={{ top: hint.top, left: hint.left }}>{hint.text}</span>, document.body) : null;
}

// Keep the previous server's first page usable until both computers update.
export async function sessionDirectory(api: MobileApi, cancelled: () => boolean, resume = false): Promise<Session[]> {
  const sessions = new Map<string, Session>();
  for (let offset = 0; !cancelled(); offset += 100) {
    let page: Session[];
    try {
      page = resume ? await api.sessions(undefined, offset || undefined, true)
        : await api.sessions(undefined, offset || undefined);
    }
    catch (error) {
      if (resume && !offset && error instanceof MobileError && error.code === "invalid_arguments")
        return sessionDirectory(api, cancelled, false);
      if (offset && error instanceof MobileError && error.code === "invalid_arguments") break;
      throw error;
    }
    const count = sessions.size;
    for (const session of page) sessions.set(session.id, session);
    if (page.length < 100 || sessions.size === count) break;
  }
  return [...sessions.values()];
}

type Snapshot = { state: Connection; data: Directory; access?: Status; grant?: string };
type Publish = (origin: string, value: Snapshot) => void;
function Reader({ source, publish, resume }: { source: Source; publish: Publish; resume: boolean }) {
  useEffect(() => {
    const { origin, api, memory } = source;
    let disposed = false;
    let pending = false;
    let again = false;
    let timer: number | undefined;
    let generation = 0;
    let version: string | undefined;
    let cached: Snapshot | undefined;
    let fullReadAt = 0;
    function clear(state: Connection, access?: Status) {
      if (state === "unauthorized" || state === "pending") resetMemory(memory, origin);
      version = undefined;
      cached = undefined;
      publish(origin, { state, access, data: empty });
    }
    async function update() {
      window.clearTimeout(timer);
      if (disposed || document.hidden) return;
      if (pending) { again = true; return; }
      pending = true;
      const current = generation;
      const cancelled = () => disposed || current !== generation;
      try {
        const before = memory.grant;
        const status = await api.status();
        if (cancelled()) return;
        if (before !== memory.grant && memory.grant !== status.device_id) {
          again = true;
          return;
        }
        if (!status.authorized || !status.device_id || !api.forDevice) {
          clear(status.pairing_state === "pending" ? "pending" : "unauthorized", status.authorized
            ? { ...status, authorized: false, pairing_state: "none", device_name: null } : status);
          return;
        }
        if (memory.grant && memory.grant !== status.device_id) clear("checking");
        if (memory.grant !== undefined && memory.grant !== status.device_id) resetMemory(memory, origin);
        const bound = api.forDevice(status.device_id);
        memory.grant = status.device_id;
        memory.intentKey = bound.workspaceKey;
        // Revoke access before waiting for a potentially slow directory refresh.
        if (cached?.access?.allow_project_files && !status.allow_project_files && cached.grant === status.device_id) {
          version = undefined;
          cached = { ...cached, access: status };
          publish(origin, cached);
        }
        const revision = status.history_search && bound.directoryVersion ? await bound.directoryVersion() : undefined;
        if (cancelled()) return;
        // A periodic full check also picks up changes outside SQLite (CLI availability, files).
        if (revision && revision === version && cached && cached.grant === status.device_id &&
            cached.access?.allow_project_files === status.allow_project_files &&
            Date.now() - fullReadAt < 90000) return;
        const [sessions, projects, agents, tasks] = await Promise.all([
          sessionDirectory(bound, cancelled, resume), bound.projects(), bound.agents(), bound.tasks(),
        ]);
        if (!cancelled() && memory.grant === status.device_id) {
          version = revision;
          fullReadAt = Date.now();
          cached = { state: "online", access: status, grant: status.device_id, data: { sessions, projects, agents, tasks } };
          publish(origin, cached);
        }
      } catch (error) {
        if (!cancelled()) {
          if (error instanceof MobileError && [401, 403].includes(error.status)) clear("unauthorized");
          else offline();
        }
      } finally {
        pending = false;
        if (!disposed && !document.hidden) timer = window.setTimeout(update, again ? 0 : version ? 6500 : 15000);
        again = false;
      }
    }
    const refresh = () => { generation++; version = undefined; void update(); };
    function offline() {
      generation++;
      version = undefined;
      publish(origin, { state: "offline", data: cached && cached.grant === memory.grant ? cached.data : empty });
    }
    void update();
    window.addEventListener("offline", offline);
    window.addEventListener("online", refresh);
    window.addEventListener("pageshow", refresh);
    document.addEventListener("visibilitychange", refresh);
    return () => {
      disposed = true;
      window.clearTimeout(timer);
      window.removeEventListener("offline", offline);
      window.removeEventListener("online", refresh);
      window.removeEventListener("pageshow", refresh);
      document.removeEventListener("visibilitychange", refresh);
    };
  }, [source, publish, resume]);
  return null;
}

export function LinkedProvider({ sources, children }: { sources: Source[]; children: ReactNode }) {
  const [resume, setResume] = useState(false);
  const [snapshots, setSnapshots] = useState(new Map<string, Snapshot>());
  useEffect(() => {
    setSnapshots(prev => new Map([...prev].filter(([id]) => sources.some(source => source.origin === id))));
  }, [sources]);
  const publish = useMemo<Publish>(() => (origin, next) => setSnapshots(previous => {
    const copy = new Map(previous);
    copy.set(origin, next);
    return copy;
  }), []);
  // The open detail verifies access more frequently than the background directory.
  // Invalidate both the old list and any outstanding reads when its grant changes.
  const [generations, setGenerations] = useState(new Map<string, number>());
  const readers = useMemo(() => sources.map(source => {
    const id = source.origin;
    const refresh = () => setGenerations(previous => new Map(previous).set(id, (previous.get(id) ?? 0) + 1));
    return { ...source, refresh, onGrantChange: (expectedGrant?: string) => {
      if (expectedGrant && source.memory.grant && expectedGrant !== source.memory.grant) return;
      resetMemory(source.memory, id);
      setSnapshots(previous => {
        const next = new Map(previous);
        next.delete(id);
        return next;
      });
      refresh();
    } };
  }), [sources]);
  const tones = useDeviceTones(sources);
  const links = useMemo(() => readers.map(source => {
    const snapshot = snapshots.get(source.origin);
    return { ...source, ...(snapshot?.data ?? empty), tone: tones[source.origin], grant: snapshot?.grant, access: snapshot?.access, state: snapshot?.state ?? "checking" as const };
  }), [readers, snapshots, tones]);
  return <Linked.Provider value={links}>
    {!!sources.length && <DeviceFocusHint />}
    {sources.map(source => <Reader key={linkedKey(source.origin, String(generations.get(source.origin) ?? 0))} source={source} publish={publish} resume={resume} />)}
    <RequestResume.Provider value={setResume}>{children}</RequestResume.Provider>
  </Linked.Provider>;
}
