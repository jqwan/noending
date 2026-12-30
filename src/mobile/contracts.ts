import type { TerminalMessageDelivery } from "../types";

export type ObjectKind = "session" | "agent" | "project" | "task";
export type Agent = { id: string; name: string; project_id: string | null };
export type Project = {
  id: string; name: string; kind?: string; is_agent?: boolean; last_activity_at?: string;
  path_count?: number; missing_path_count?: number;
};
export type Task = {
  agent_project_name?: string | null;
  id:string; title:string; description:string; created_at?:string; updated_at?:string; project_ids?:string[];
  conclusion?:string;
  status?:keyof typeof import("../taskLabels").taskStatus; priority?:string; due_at?:string|null;
  owner_name?:string|null; lead_session_id?:string|null;
  counts?:import("../taskLabels").TaskCounts;
};
export type TaskDetail = Task & {
  dispatches?: (import("../taskLabels").DispatchState & {id:string;item_id:string;round:number;created_at?:string})[];
  items: import("../taskLabels").TaskItem[];
};
export type SessionTaskWorkItem = {
  id: string; title: string; status: string; blocked: boolean;
  activity_status: string | null; dispatch_id: string | null;
};
export type SessionTaskWork = {
  task_id: string; title: string; status: string; role: "lead" | "worker"; items: SessionTaskWorkItem[];
};
export type Session = {
  id: string; title: string | null; agent: string; project_id: string | null;
  current_item_title?: string | null;
  latest_message_seq?: number;
  started_at?: string | null; last_conversation_at?: string | null;
  archived_at: string | null; last_activity_at: string | null;
  activity: { state: string; revision: number; unread: boolean } | null;
  live: boolean; can_resume?: boolean; resume_reason?: string | null;
};
export type ConversationMessage = { id: string; ordinal: number; role: string; content: string; ts: string | null };
export type HistoryPage = {
  generation: number; messages: ConversationMessage[]; total: number;
  tail_ordinal: number; remaining: number; next_before_ordinal: number | null;
};
export type Letter = {
  type?: import("../features/sessions/mailboxOrigin").LetterType;
  replied: boolean;
  reply_required: boolean;
  subject?: string | null;
  reply_to?: string | null;
  remote_contact?: import("../types").WorkspaceContact;
  id: string; body: string; created_at: string; read_at: string | null;
  sender_session_id: string; revision: number;
};
export type LettersPage = { items: Letter[]; next_cursor: number | null; unread: number; total?: number };
export type Status = {
  authorized: boolean;
  history_search?: boolean;
  pairing_state: "none" | "pending" | "approved" | "disabled" | "denied";
  device_name: string | null;
  device_id?: string | null;
};
export type IntentRecord = { request_id: string; kind: "session"; target: string } & (
  { action: "send" | "resume" } | { action: "message"; delivery: TerminalMessageDelivery; resume_if_needed?: true }
);
export type Receipt = {
  status: "running" | "completed" | "interrupted";
  response?: { ok: boolean; data?: unknown; error?: { code: string; message: string } } | null;
};
export interface MobileApi {
  readonly workspaceKey?: string;
  forDevice?(id: string): MobileApi;
  directoryVersion?(): Promise<string>;
  searchHistory?(query: string, sessionId?: string, beforeOrdinal?: number): Promise<{ items: (import("../types").MessageSearchHit & { ordinal: number })[]; has_more: boolean }>;
  hosts?(): Promise<string[]>;
  status(signal?: AbortSignal): Promise<Status>;
  discover(): Promise<{ service: string; version: number }>;
  requestAccess(): Promise<Status>;
  running?(): Promise<Session[]>;
  agents(): Promise<Agent[]>;
  sessions(projectId?: string, offset?: number, resume?: boolean): Promise<Session[]>;
  session(id: string): Promise<Session>;
  history(id: string, params?: { before_ordinal?: number; after_ordinal?: number }): Promise<HistoryPage>;
  mailbox(id: string, cursor?: number, filter?: import("../features/sessions/mailboxOrigin").MailFilter): Promise<LettersPage>;
  send(intent: IntentRecord, body: string): Promise<{ message_id: string; created_at: string }>;
  sendMessage(intent: Extract<IntentRecord, { action: "message" }>, body: string): Promise<{ session_id: string }>;
  resume(intent: IntentRecord): Promise<{ session_id: string; already_live: boolean }>;
  receipt(requestId: string): Promise<Receipt>;
  projects(): Promise<Project[]>;
  project(id: string): Promise<Project>;
  tasks(projectId?: string): Promise<Task[]>;
  task(id: string): Promise<TaskDetail>;
  sessionDispatchStatus(id: string): Promise<import("../types").SessionDispatchStatus>;
  sessionTaskWork(id: string): Promise<SessionTaskWork[]>;
}
export class MobileError extends Error {
  constructor(message: string, public readonly status: number, public readonly code = "") { super(message); }
}
