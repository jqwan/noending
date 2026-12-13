import { useEffect, useMemo, useState } from "react";
import { api } from "../../api";
import { affectsSidebar, EVT_SYNCED } from "../../app/routes";
import { removedTargets } from "../../app/removedTargets";
import type { ProjectFileRoots, SessionDetail } from "../../types";
import { projectDetailCache } from "../projects/projectDetailCache";

export function sessionFilesProjectId(detail: SessionDetail | null | undefined) {
  return detail?.workspace_path?.project_id ?? detail?.session.project_id ?? null;
}

/** The registered project's complete root list also covers sessions started in a subdirectory. */
export function useSessionFiles(sessionId: string | null, projectId: string | null, cwd: string | null | undefined) {
  const boundProject = sessionId ? projectId : null;
  const [project, setProject] = useState<ProjectFileRoots | null>(
    () => boundProject ? projectDetailCache.get(boundProject) ?? null : null,
  );
  useEffect(() => {
    if (!boundProject) {
      setProject(null);
      return;
    }
    // Adjacent session views can share the same roots. Keep the pane mounted
    // during sync, but never publish a superseded set of directories.
    let active = true;
    let reading = false;
    let pending = false;
    const refresh = async () => {
      if (removedTargets.projects.has(boundProject)) {
        setProject(null);
        return;
      }
      if (reading) {
        pending = true;
        return;
      }
      reading = true;
      do {
        pending = false;
        let detail: ProjectFileRoots | null;
        try {
          detail = await api.getProjectFileRoots(boundProject);
        } catch {
          detail = null;
        }
        if (active && !pending) setProject(removedTargets.projects.has(boundProject) ? null : detail);
      } while (active && pending);
      reading = false;
    };
    const onSync = (event: Event) => { if (affectsSidebar(event, "projects")) void refresh(); };
    setProject(projectDetailCache.get(boundProject) ?? null);
    void refresh();
    window.addEventListener(EVT_SYNCED, onSync);
    return () => { active = false; window.removeEventListener(EVT_SYNCED, onSync); };
  }, [boundProject]);
  return useMemo(() => project && project.project.id === boundProject && sessionId && !removedTargets.projects.has(boundProject)
    ? { project, scopeKey: `session:${sessionId}`, cwd: cwd ?? null }
    : null, [project, boundProject, sessionId, cwd]);
}
