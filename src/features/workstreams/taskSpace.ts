import { useWriteIntent } from "../../hooks/useWriteIntent";
import { useCallback, useEffect, useState } from "react";
import type { WorkstreamCardData } from "../../types";
import type { TaskWrite } from "../../api";
import { api } from "../../api";
import { notifyDataChanged } from "../../app/routes";
import { useRefreshSignal } from "../../components/common";
import { createReadResource } from "../../hooks/readResource";

import { taskStatus, itemStatus, priorityLabels, type DispatchState, type TaskItem, stopVerified } from "../../taskLabels";
export { taskStatus, itemStatus, priorityLabels };
export type TaskStatus = keyof typeof taskStatus;
export type Priority = keyof typeof priorityLabels;
export const options = (values: Record<string, string>) => Object.entries(values).map(([value, label]) => ({ value, label }));

export interface Activity {
  id: number; kind: string; actor: string | null; created_at: string; lead_session_id?: string | null;
}
export interface Dispatch extends DispatchState {
  id:string; item_id:string; round:number; sender_session_id:string;
  project_id?:string|null; instruction?:string; message_id?:string;
  reason?:string; proof?:string; confirmed_at?:string; created_at:string; reviewed_at?:string | null;
  supplements?: {message_id:string; body:string | null; created_at:string | null; answer_to?:string | null}[];
  replies?: {feedback?:import("../sessions/mailboxOrigin").MailFeedback | null; message_id:string; late:boolean; created_at:string; body?:string}[];
}
export function unresolved(d: Dispatch) {
  return d.active || (["uncertain","delivered"].includes(d.delivery) && !stopVerified(d));
}
export interface FlowItem extends TaskItem {
  status: keyof typeof itemStatus;
  blocked: boolean;
  revision: number;
  progress?: { message: string; updated_at: string };
}
export interface Overview extends WorkstreamCardData {
  version:number; status:TaskStatus; priority:Priority;
  can_manage:boolean;
  follow_ups?: {id:string; name:string; next_at:number}[];
  next_cursor?:number; activities:Activity[]; dispatches:Dispatch[];
  items: FlowItem[];
}
export const taskOverview = createReadResource(id => api.taskRead<Overview>("task_get", {task_id:id}));

export function useOverview(id: string) {
  const data = taskOverview.useValue(id);
  const [error, setError] = useState("");
  const read = useCallback((changed: boolean) => {
    taskOverview.revalidate(id, changed).then(() => setError(""), e => setError(String(e)));
  }, [id]);
  const refresh = useCallback(() => read(true), [read]);
  useRefreshSignal(refresh);
  useEffect(() => {
    setError("");
    read(false);
    const timer = window.setInterval(() => { if (!document.hidden) read(false); }, 4000);
    window.addEventListener("focus", refresh);
    return () => { clearInterval(timer); window.removeEventListener("focus", refresh); };
  }, [read, refresh]);
  return { data, error, refresh };
}

// One id per intent, including a retry after a lost response.
export function useTaskWrite(taskId: string) {
  const send = useWriteIntent();
  return async ({kind, ...action}: {kind:TaskWrite} & Record<string, unknown>) => {
    const args = {...action, ...(taskId && {task_id:taskId})};
    const result = await send([kind,args], id=>api.taskWrite(kind,args,id));
    if (taskId) void taskOverview.refresh(taskId).catch(() => {});
    notifyDataChanged(["sessions"]);
    return result;
  };
}

export function useSpaceQuery<T>(taskId: string, query: {kind:"task_get"|"task_leads"} & Record<string, unknown>, refreshKey?: string | number, enabled=true) {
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
