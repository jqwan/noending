import { useWriteIntent } from "../../hooks/useWriteIntent";
import { useCallback, useEffect, useState } from "react";
import type { WorkstreamCardData } from "../../types";
import type { TaskWrite } from "../../api";
import { api } from "../../api";
import { notifyDataChanged } from "../../app/routes";
import { useRefreshSignal } from "../../components/common";
import { createReadResource } from "../../hooks/readResource";

import { taskStatus, itemStatus, priorityLabels, deliveries, feedback, stopVerified } from "../../taskLabels";
export { taskStatus, itemStatus, priorityLabels };
export type TaskStatus = keyof typeof taskStatus;
export type Priority = keyof typeof priorityLabels;
export const options = (values: Record<string, string>) => Object.entries(values).map(([value, label]) => ({ value, label }));

export interface Activity {
  id: number; item_id?: string; kind: string; actor: string | null; created_at: string;
  data: {
    dispatch_id?: string; delivery?: Dispatch["delivery"]; feedback?: Dispatch["feedback"];
    text?: string; result_version?: string; evidence?: string; status?: string; progress?: string; title?: string};
}
export interface Dispatch {
  id:string; item_id:string; round:number; sender_session_id:string; target_session_id:string;
  project_id?:string; instruction?:string; message_id?:string; delivery:keyof typeof deliveries;
  feedback:keyof typeof feedback; reason?:string; proof?:string; verified_stop?:string; stop_verified?:boolean; confirmed_at?:string; active:boolean; created_at:string;
  replies?: {message_id:string; late:boolean; created_at:string; body?:string}[];
}
export function unresolved(d: Dispatch) {
  return d.active || (["uncertain","delivered"].includes(d.delivery) && !stopVerified(d));
}
export interface FlowItem {
  id: string; title: string; description: string; status: keyof typeof itemStatus;
  progress: string; next_step: string; criteria: string; blocker: string;
  result_version: string; evidence: string; review: string; revision: number;
}
export interface Overview extends WorkstreamCardData {
  version:number; status:TaskStatus; priority:Priority; criteria:string;
  can_manage:boolean; can_edit_documents:boolean; transfer_agent_id?:string;
  reconcile_pending?: { dispatch_id: string; message_id: string; created_at: string }[];
  next_cursor?:number; activities:Activity[]; dispatches:Dispatch[];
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


export const taskOverview = createReadResource(id => api.taskRead<Overview>("task_get", {task_id:id}));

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
  const send = useWriteIntent();
  return async ({kind, ...action}: {kind:TaskWrite} & Record<string, unknown>) => {
    const args = {...action, ...(taskId && {task_id:taskId})};
    const result = await send([kind,args], id=>api.taskWrite(kind,args,id));
    if (taskId) void taskOverview.refresh(taskId).catch(() => {});
    notifyDataChanged([]);
    return result;
  };
}

export function useSpaceQuery<T>(taskId: string, query: {kind:"task_get"|"document_get"|"document_list"} & Record<string, unknown>, refreshKey?: string | number, enabled=true) {
  const [retry, setRetry] = useState(0);
  const key = JSON.stringify([taskId, query]);
  const [state, setState] = useState<{key: string; value?: T; error?: string}>();
  useEffect(() => {
    let current = true;
    if (!enabled) return;
    const [id, {kind, ...args}] = JSON.parse(key);
    api.taskRead<T>(kind, {task_id:id,...args}).then(value => {
      if (current) setState({key, value});
    }, error => {
      if (current) setState({key, error: String(error)});
    });
    return () => { current = false; };
  }, [key, retry, refreshKey, enabled]);
  return { ...(state?.key === key ? state : {}), retry: () => setRetry(n => n + 1) };
}
