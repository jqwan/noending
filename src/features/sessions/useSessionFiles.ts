import { useEffect, useMemo } from "react";
import { createReadResource } from "../../hooks/readResource";
import { api } from "../../api";
import { affectsSidebar, EVT_SYNCED } from "../../app/routes";
import { removedTargets } from "../../app/removedTargets";
import type { ProjectFileRoots, SessionDetail } from "../../types";
import { projectDetailCache } from "../projects/projectDetailCache";

// 仅项目根目录可复用，打开的文件和阅读位置仍按会话隔离。
const projectRoots = createReadResource(id => api.getProjectFileRoots(id));

export function prepareSessionFiles(detail: SessionDetail) {
  const id = sessionFilesProjectId(detail);
  if (!id || removedTargets.projects.has(id) || projectDetailCache.has(id)) return;
  return projectRoots.ensure(id)?.catch(() => {
    // 辅助读取失败不能阻止打开会话，挂载后再次读取。
  });
}

export function sessionFilesProjectId(detail: SessionDetail | null | undefined) {
  return detail?.workspace_path?.project_id ?? detail?.session.project_id ?? null;
}

/** The registered project's complete root list also covers sessions started in a subdirectory. */
export function useSessionFiles(sessionId: string | null, projectId: string | null, cwd: string | null | undefined) {
  const boundProject = sessionId ? projectId : null;
  const roots = projectRoots.useValue(boundProject ?? "");
  const project = roots === undefined && boundProject ? projectDetailCache.get(boundProject) : roots;
  useEffect(() => {
    if (!boundProject) return;
    // Adjacent session views can share the same roots. Keep the pane mounted
    // during sync, but never publish a superseded set of directories.
    let active = true;
    let reading = false;
    let pending = false;
    const refresh = async () => {
      if (removedTargets.projects.has(boundProject)) {
        projectRoots.set(boundProject, null);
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
        if (active && !pending) projectRoots.set(boundProject, removedTargets.projects.has(boundProject) ? null : detail);
      } while (active && pending);
      reading = false;
    };
    const onSync = (event: Event) => { if (affectsSidebar(event, "projects")) void refresh(); };
    void refresh();
    window.addEventListener(EVT_SYNCED, onSync);
    return () => { active = false; window.removeEventListener(EVT_SYNCED, onSync); };
  }, [boundProject]);
  return useMemo(() => project && project.project.id === boundProject && sessionId && !removedTargets.projects.has(boundProject)
    ? { project, scopeKey: `session:${sessionId}`, cwd: cwd ?? null }
    : null, [project, boundProject, sessionId, cwd]);
}

// The file reader remembers the last handled request across chat and terminal
// mounts. Both views of the same session must use the same sequence.
let fileSequence = 0;
export function nextSessionFileRequest() {
  return ++fileSequence;
}
