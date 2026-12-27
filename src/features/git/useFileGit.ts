import { useEffect, useMemo, useState } from "react";
import { EVT_SYNCED } from "../../app/routes";
import { useViewState } from "../../hooks/useViewState";
import { listItemWorktrees } from "../projects/itemWorktrees";
import { gitApi, type Change, type GitStatus } from "./gitApi";

// The task list and the registered directories can arrive in either order.
// Remember manual choices only for the current assignment, then restore the prior root.
export function useFileRoot(projectId: string, scopeKey: string, visible: boolean, fallback?: string) {
  const session = scopeKey.startsWith("session:") ? scopeKey.slice(8) : "";
  const key = JSON.stringify([projectId, scopeKey]);
  const [preferred, setPreferred] = useViewState<string | null>(`files.root.${key}`, null);
  const [{ active, override }, setWork] = useViewState<{ active: string | null; override: string | null }>(
    `files.worktree.${key}`, { active: null, override: null });
  const [error, setError] = useState("");
  const [retry, setRetry] = useState(0);
  const [resolved, setResolved] = useState(!session);

  useEffect(() => {
    if (!visible || !session) return;
    let current = true;
    let loading = false;
    let queued = false;
    const refresh = async () => {
      if (loading) { queued = true; return; }
      loading = true;
      do {
        queued = false;
        try {
          const rows = await listItemWorktrees(projectId);
          if (!current || queued) continue;
          const assigned = rows.filter(row => row.active && (row.session_id === session || row.session_ids?.includes(session)) && row.root_id && row.path !== null);
          const next = (assigned.find(row => row.item_id) ?? (assigned.length === 1 ? assigned[0] : undefined))?.root_id ?? null;
          setError("");
          setWork(old => old.active === next ? old : { active: next, override: null });
        } catch (reason) {
          if (current && !queued) setError(String(reason));
        } finally {
          if (current && !queued) setResolved(true);
        }
      } while (current && queued);
      loading = false;
    };
    void refresh();
    window.addEventListener(EVT_SYNCED, refresh);
    return () => { current = false; window.removeEventListener(EVT_SYNCED, refresh); };
  }, [visible, session, projectId, retry]);

  return {
    active, preferred, resolved, error, retry: () => setRetry(n => n + 1),
    selected: active ? override ?? active : preferred ?? fallback,
    select: (id: string) => active ? setWork({ active, override: id }) : setPreferred(id),
  };
}

export function isConflict(change: Change) {
  return ["DD", "AU", "UD", "UA", "DU", "AA", "UU"].includes(change.index + change.worktree);
}

export function hasChange(change: Change, staged: boolean) {
  if (isConflict(change) || change.index === "?") return !staged;
  return !!(staged ? change.index : change.worktree).trim();
}

function markers(changes: Change[]) {
  const result = new Map<string, string>();
  for (const change of changes) {
    const code = isConflict(change) ? "U" : (change.index + change.worktree).trim();
    result.set(change.path, code);
    for (let i = change.path.indexOf("/"); i !== -1; i = change.path.indexOf("/", i + 1)) {
      const parent = change.path.slice(0, i);
      if (!result.has(parent)) result.set(parent, "•");
    }
  }
  return result;
}

interface Result {
  root: string;
  status: GitStatus | null;
  error?: string;
}

export function useFileGit(projectId: string, root: string, visible: boolean, refreshKey?: number) {
  const [result, setResult] = useState<Result>();
  const [version, setVersion] = useState(0);
  const [loading, setLoading] = useState(false);
  const refresh = () => setVersion(n => n + 1);
  useEffect(() => {
    if (!root || !visible) return;
    if (result?.root !== root) setResult(undefined);
    let current = true;
    setLoading(true);
    void gitApi.status(projectId, root).then(status => {
      if (!current) return;
      if (status != null && (!Array.isArray(status.changes) || !Array.isArray(status.branches) || typeof status.head !== "string")) {
        setResult({ root, status: null, error: "无法读取 Git 状态，请刷新重试" });
      } else {
        setResult({ root, status });
      }
    }, reason => {
      if (current) setResult({ root, status: null, error: String(reason) });
    }).finally(() => { if (current) setLoading(false); });
    window.addEventListener("focus", refresh);
    return () => { current = false; window.removeEventListener("focus", refresh); };
  }, [projectId, root, visible, version, refreshKey]);
  const data = result?.root === root ? result : null;
  const status = data?.status;
  const marks = useMemo(() => markers(status?.changes ?? []), [status]);
  return { status, marks, loading, error: data?.error, refresh };
}
