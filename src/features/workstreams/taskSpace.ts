import { useCallback, useEffect, useRef, useState } from "react";
import { showToast } from "../../components/Toast";
import { api } from "../../api";
import { notifyDataChanged } from "../../app/routes";
import { useRefreshSignal } from "../../components/common";
import { createReadResource } from "../../hooks/readResource";

export const taskStatus = { pending: "待开始", active: "进行中", paused: "已暂停", completed: "已完成", cancelled: "已取消" };
export const itemStatus = { pending: "待接手", active: "进行中", blocked: "受阻", review: "待验收", completed: "已完成", cancelled: "已取消" };
export const priorityLabels = { low: "低", normal: "普通", high: "高", urgent: "紧急" };
export type TaskStatus = keyof typeof taskStatus;
export type Priority = keyof typeof priorityLabels;
export const options = (values: Record<string, string>) => Object.entries(values).map(([value, label]) => ({ value, label }));

export interface Activity {
  id: number;
  item_id: string | null;
  kind: string;
  session_id: string | null;
  session_name?: string | null;
  created_at: string;
  data: {
    text?: string; next_step?: string; version?: string; evidence?: string; approved?: boolean; remaining?: string;
    document_id?: string; document_version?: number; title?: string; criteria?: string; status?: TaskStatus;
    priority?: Priority; due_at?: string | null; lead_session_id?: string | null; previous_executor_id?: string | null;
    message_seq?: number; target_id?: string; executor_id?: string; assignment_version?: number; pinned?: boolean;
  };
}

export interface FlowItem {
  id: string; title: string; description: string; status: keyof typeof itemStatus;
  executor_id: string | null; executor_name: string | null; invitee_id: string | null; invitee_name?: string | null;
  assignment_version: number; claimed_at: string | null; progress: string; next_step: string;
  criteria: string; blocker: string; pinned: boolean; submission: Activity | null; review: Activity | null;
  revision: number;
}
export interface Overview {
  task_id: string; status: TaskStatus; priority: Priority; criteria: string; due_at: string | null; updated_at: string;
  lead_session_id?: string | null; lead_session_label?: string | null; lead_unavailable?: boolean;
  counts: Record<keyof typeof itemStatus | "total", number>;
  items: FlowItem[];
}
export interface Doc {
  id: string; title: string; version: number; item_ids: string[]; author: string | null;
  updated_at: string; summary: string; can_edit: boolean;
}
export interface DocumentView extends Doc {
  body: string; current_version: number;
  versions: { version: number; author: string | null; summary: string; created_at: string }[];
}
export type DocumentPage = {items: Doc[]; more: boolean; snapshot: number};
export type OpenDoc = (id: string, version?: number) => void;

export const taskOverview = createReadResource(id => api.taskSpaceRead<Overview>(id, { kind: "overview" }));

export function useOverview(id: string) {
  const data = taskOverview.useValue(id);
  const [error, setError] = useState("");
  const refresh = useCallback(() => {
    taskOverview.revalidate(id).then(() => setError(""), e => setError(String(e)));
  }, [id]);
  useRefreshSignal(refresh);
  useEffect(() => {
    setError("");
    refresh();
    const timer = window.setInterval(() => { if (!document.hidden) refresh(); }, 4000);
    window.addEventListener("focus", refresh);
    return () => { clearInterval(timer); window.removeEventListener("focus", refresh); };
  }, [refresh]);
  return { data, error, refresh };
}

// One id per intent, including a retry after a lost response.
export function useTaskWrite(taskId: string) {
  const last = useRef<{key: string; id: string} | undefined>(undefined);
  return async (action: Record<string, unknown>) => {
    const key = JSON.stringify([taskId, action]);
    if (last.current?.key !== key) last.current = {key, id: crypto.randomUUID()};
    const result = await api.taskSpaceWrite(taskId, action, last.current.id);
    last.current = undefined;
    if (result.notification === "no_contact") showToast("已保存。未指定负责会话，未发送通知。");
    if (result.notification === "unavailable") showToast("已保存。收件会话不可用，未发送通知。");
    void taskOverview.refresh(taskId).catch(() => {});
    notifyDataChanged([]);
    return result;
  };
}

export function useSpaceQuery<T>(taskId: string, query: Record<string, unknown>, refreshKey?: string | number) {
  const [retry, setRetry] = useState(0);
  const key = JSON.stringify([taskId, query]);
  const [state, setState] = useState<{key: string; value?: T; error?: string}>();
  useEffect(() => {
    let current = true;
    const [id, args] = JSON.parse(key);
    api.taskSpaceRead<T>(id, args).then(value => {
      if (current) setState({key, value});
    }, error => {
      if (current) setState({key, error: String(error)});
    });
    return () => { current = false; };
  }, [key, retry, refreshKey]);
  return { ...(state?.key === key ? state : {}), retry: () => setRetry(n => n + 1) };
}
