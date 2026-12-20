import type { TerminalMessageDelivery } from "../types";

export type ObjectKind = "session" | "agent" | "project" | "task";
export type Agent = { task_ids?: string[]; id: string; name: string; specialty: string | null; project_id: string | null };
export type Project = {
  id: string; name: string; kind?: string; last_activity_at?: string;
  path_count?: number; missing_path_count?: number;
};
type TaskSummary = {
  status: string;
  priority: string;
  due_at?: string | null;
  counts: { total: number; completed: number; review: number; blocked: number };
};
export type Task = { id: string; title: string; description: string; created_at?: string; updated_at?: string; project_ids?: string[]; flow?: TaskSummary };
export type TaskDetail = Task & Partial<TaskSummary> & {
  criteria?: string;
  documents?: { id: string; title: string; version: number }[];
  items: {
    id: string; title: string; description: string; details: string[]; status?: string;
    executor_name?: string; progress?: string; next_step?: string; blocker?: string; pinned?: boolean;
    version?: string; review?: string; remaining?: string; criteria?: string;
  }[];
};
export type Session = {
  id: string; title: string | null; agent: string; project_id: string | null;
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
  id: string; body: string; created_at: string; read_at: string | null;
  sender_session_id: string | null; revision: number;
};
export type LettersPage = { items: Letter[]; next_cursor: number | null; unread: number; total?: number };
export type Status = {
  authorized: boolean;
  allow_project_files?: boolean;
  allow_terminal_control?: boolean;
  history_search?: boolean;
  pairing_state: "none" | "pending" | "approved" | "disabled" | "denied";
  device_name: string | null;
  device_id?: string | null;
};
export type IntentRecord = { request_id: string; kind: "session"; target: string } & (
  { action: "send" | "resume" } | { action: "message"; delivery: TerminalMessageDelivery }
);
export type Receipt = {
  status: "running" | "completed" | "interrupted";
  response?: { ok: boolean; data?: unknown; error?: { code: string; message: string } } | null;
};
export type FileRequest = { action: "roots" } | { action: "list" | "read"; root: string; path: string[]; cursor?: string };
export type FileResult = {
  roots?: { id: string; name: string }[];
  entries?: { name: string; kind: "directory" | "file" | "unavailable" }[];
  next_cursor?: string | null;
  kind?: "text" | "binary";
  text?: string;
  truncated?: boolean;
  revision?: string;
  size?: number;
};
export interface MobileApi {
  readonly workspaceKey?: string;
  forDevice?(id: string): MobileApi;
  terminalRequest?<T>(path: string, body?: unknown): Promise<T>;
  directoryVersion?(): Promise<string>;
  searchHistory?(query: string, sessionId?: string): Promise<{ items: (import("../types").MessageSearchHit & { ordinal: number })[]; has_more: boolean }>;
  hosts?(): Promise<string[]>;
  files?(id: string, request: FileRequest): Promise<FileResult>;
  status(signal?: AbortSignal): Promise<Status>;
  discover(): Promise<{ service: string; version: number }>;
  requestAccess(): Promise<Status>;
  running?(): Promise<Session[]>;
  agents(): Promise<Agent[]>;
  sessions(projectId?: string, offset?: number, resume?: boolean): Promise<Session[]>;
  session(id: string): Promise<Session>;
  history(id: string, params?: { before_ordinal?: number; after_ordinal?: number }): Promise<HistoryPage>;
  mailbox(id: string, cursor?: number): Promise<LettersPage>;
  send(intent: IntentRecord, body: string): Promise<{ message_id: string; created_at: string }>;
  sendMessage(intent: Extract<IntentRecord, { action: "message" }>, body: string): Promise<{ session_id: string }>;
  resume(intent: IntentRecord): Promise<{ session_id: string; already_live: boolean }>;
  receipt(requestId: string): Promise<Receipt>;
  projects(): Promise<Project[]>;
  project(id: string): Promise<Project>;
  tasks(projectId?: string): Promise<Task[]>;
  task(id: string): Promise<TaskDetail>;
  taskDocument?(task: string, id: string, version: number): Promise<{ title: string; body: string; version: number }>;
}
export class MobileError extends Error {
  constructor(message: string, public readonly status: number, public readonly code = "") { super(message); }
}
