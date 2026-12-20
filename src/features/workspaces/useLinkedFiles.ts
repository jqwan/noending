import { useEffect, useMemo, useState } from "react";
import type { FilePanelContext } from "../../components/DetailLayout";
import { MobileError, type FileRequest } from "../../mobile/contracts";
import type { WorkspacePath } from "../../types";
import { type LinkedSource } from "./linked";

// Scope the reader and all of its remembered state by device and grant.
// Local project/file commands must never receive a remote path.
export function useLinkedFiles(source?: LinkedSource, projectId?: string | null, scopeKey?: string) {
  const [result, setResult] = useState<{ key: string; paths?: WorkspacePath[]; error?: string; retryable?: boolean }>();
  const [attempt, setAttempt] = useState(0);
  const grant = source?.grant;
  const enabled = source?.state === "online" && source.access?.authorized && source.access.device_id === grant
    && source.access.allow_project_files
    && !source.agents.some(a => a.project_id === projectId);
  const key = enabled && projectId && grant ? JSON.stringify([source.origin, grant, projectId]) : "";
  const api = source?.api;
  const invalidate = source?.onGrantChange;
  const read = useMemo(() => {
    if (!key || !grant || !projectId) return;
    const load = api?.forDevice?.(grant).files;
    if (!load) return;
    return async (request: FileRequest) => {
      try { return await load(projectId, request); }
      catch (error) {
        if (error instanceof MobileError && [401, 403].includes(error.status)) {
          setResult(old => old?.key === key ? { key, error: "未获文件预览权限" } : old);
          invalidate?.(grant);
        }
        throw error;
      }
    };
  }, [key, grant, api, projectId, invalidate]);
  useEffect(() => {
    let active = true;
    setResult(undefined);
    if (read) void read({ action: "roots" }).then(({ roots }) => {
      if (active) setResult({ key, paths: (roots ?? []).map(({ id, name }) => ({
        id, canonical_path: name, project_id: key, git_state: "none", git_kind: null, exists: true,
      })) });
    }, error => {
      if (!active) return;
      const status = error instanceof MobileError ? error.status : 0;
      if (status === 401 || status === 403) setResult({ key, error: "未获文件预览权限" });
      else if (status === 404) setResult({ key, error: "远程项目文件不可用" });
      else setResult({ key, error: "暂时无法读取工作目录", retryable: true });
    });
    return () => { active = false; };
  }, [read, key, attempt]);
  const paths = result?.key === key ? result.paths : undefined;
  const fileContext = useMemo<FilePanelContext | undefined>(() => {
    if (!paths?.length || !read) return;
    return {
      scopeKey: scopeKey ?? JSON.stringify(["linked", key, null]),
      project: {
        project: { id: key, name: "", visibility: "normal", git_id: null, name_customized: false, created_at: "", updated_at: "" },
        workspace_paths: paths,
      },
      reads: {
        async listProjectFiles(_, root, path, cursor) {
          const data = await read({ action: "list", root, path, cursor: cursor ?? undefined });
          return { entries: data.entries ?? [], next_cursor: data.next_cursor ?? null };
        },
        async readProjectFile(_, root, path) {
          const data = await read({ action: "read", root, path });
          return { revision: data.revision ?? "", kind: data.kind ?? "binary",
            text: data.text ?? null, size: data.size ?? 0, truncated: !!data.truncated };
        },
      },
    };
  }, [read, key, scopeKey, paths]);
  const current = result?.key === key ? result : undefined;
  const error = key && !read ? "当前工作区不支持文件预览" : current?.error;
  const retry = current?.retryable ? () => setAttempt(value => value + 1) : undefined;
  return { fileContext, paths, error, retry };
}
