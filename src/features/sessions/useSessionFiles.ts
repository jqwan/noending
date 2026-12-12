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
  const [project, setProject] = useState<ProjectFileRoots | null>(
    () => projectId ? projectDetailCache.get(projectId) ?? null : null,
  );
  useEffect(() => {
    if (!projectId || !sessionId) return;
    let current = 0;
    const refresh = async () => {
      const revision = ++current;
      try {
        const detail = await api.getProjectFileRoots(projectId);
        if (revision === current) setProject(removedTargets.projects.has(projectId) ? null : detail);
      } catch {
        if (revision === current) setProject(null);
      }
    };
    const onSync = (event: Event) => { if (affectsSidebar(event, "projects")) void refresh(); };
    setProject(projectDetailCache.get(projectId) ?? null);
    void refresh();
    window.addEventListener(EVT_SYNCED, onSync);
    return () => { current++; window.removeEventListener(EVT_SYNCED, onSync); };
  }, [projectId, sessionId]);
  return useMemo(() => project && project.project.id === projectId && sessionId
    ? { project, scopeKey: `session:${sessionId}`, cwd: cwd ?? null }
    : null, [project, projectId, sessionId, cwd]);
}
