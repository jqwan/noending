import { useEffect, useState, useSyncExternalStore } from "react";
import { showToast } from "../../components/Toast";
import { clearPanelReferences } from "../workbench/references";
import { viewState } from "../../hooks/useViewState";
import { workspaceSettingsResource } from "../settings/settingsResources";

export const MESSAGE_LIMIT = 16 * 1024;
export const messageBytes = (text: string) => new TextEncoder().encode(text).length;

export type Attachment = {
  kind: "file" | "folder" | "path" | "image";
  path: string;
  name?: string;
  // Only a File handed to us by the clipboard/drop event is previewable.
  // A path, including a path restored from storage, never authorizes a read.
  image?: File;
};
export type MessageDraft = { text: string; quotes: string[]; attachments: Attachment[] };
export const emptyMessage: MessageDraft = { text: "", quotes: [], attachments: [] };

export function messageBody({ text, quotes, attachments }: MessageDraft) {
  const quote = quotes.map(value => value.replace(/\r\n?/g, "\n").replace(/^/gm, "> ")).join("\n\n");
  // A CLI skill invocation must remain the first word.
  const parts = text.startsWith("/") ? [text, quote] : [quote, text];
  return [...parts, attachments.map(item => item.path).join("\n")].filter(Boolean).join("\n\n");
}

export function validPath(value: unknown): value is string {
  return typeof value === "string" && /^(?:\/|[A-Za-z]:[\\/]|\\\\)/.test(value) && !/[\x00-\x1f\x7f]/.test(value);
}

export function fitsMessage(draft: MessageDraft) {
  if (messageBytes(messageBody(draft)) <= MESSAGE_LIMIT) return true;
  showToast("内容超过 16 KiB，请缩短草稿或选择较短的片段");
  return false;
}

function restore(key: string): MessageDraft {
  try {
    const draft = JSON.parse(localStorage.getItem(key) ?? "null");
    if (typeof draft?.text !== "string" || !Array.isArray(draft.quotes) || !Array.isArray(draft.attachments) ||
        !draft.quotes.every((quote: unknown) => typeof quote === "string" && quote.trim()) ||
        !draft.attachments.every((item: Attachment) => validPath(item?.path) &&
          ["file", "folder", "path", "image"].includes(item.kind) &&
          (item.name === undefined || typeof item.name === "string") && item.image === undefined)) return emptyMessage;
    return draft;
  } catch { return emptyMessage; }
}

// Different NOENDING_HOME instances can share one WebView origin and can
// even contain snapshots with identical session IDs.
function currentScope() {
  return "__TAURI_INTERNALS__" in window ? workspaceSettingsResource.get("settings")?.db_path : location.origin;
}
function storageKey(scope: string, id: string) {
  return "noending.chat.draft." + JSON.stringify([scope, id]);
}
function useDraftScope() {
  const [scope, setScope] = useState<string | null | undefined>(currentScope);
  useEffect(() => {
    if (scope !== undefined) return;
    let alive = true;
    workspaceSettingsResource.revalidate("settings").then(settings => {
      if (alive) setScope(settings.db_path || null);
    }).catch(() => {
      if (alive) {
        setScope(null);
        showToast("未能确认工作区，草稿仅在本次打开期间保留");
      }
    });
    return () => { alive = false; };
  }, [scope]);
  return scope;
}
const stateKey = (id: string) => "session." + id + ".messageDraft";

function persist(key: string, draft: MessageDraft) {
  try {
    const { text, quotes, attachments } = draft;
    if (!text && !quotes.length && !attachments.length) localStorage.removeItem(key);
    else localStorage.setItem(key, JSON.stringify({
      text, quotes, attachments: attachments.map(({ kind, path, name }) => ({ kind, path, name })),
    }));
  } catch {
    // Do not restore an older version after a quota error.
    try { localStorage.removeItem(key); } catch { /* storage disabled */ }
    showToast("本机存储不可用，草稿仅在本次打开期间保留");
  }
}

type State = { draft: MessageDraft; busy: boolean; error: string };
const waiting: State = { draft: emptyMessage, busy: true, error: "" };
const listeners = new Set<() => void>();
function subscribe(listener: () => void) {
  listeners.add(listener);
  return () => { listeners.delete(listener); };
}

export function clearMessageDraft(id: string) {
  clearPanelReferences(id);
  viewState.delete(stateKey(id));
  const scope = currentScope();
  if (scope) persist(storageKey(scope, id), emptyMessage);
  else void workspaceSettingsResource.revalidate("settings").then(settings => {
    if (settings.db_path) persist(storageKey(settings.db_path, id), emptyMessage);
  }).catch(() => showToast("未能清除本机草稿"));
  listeners.forEach(notify => notify());
}

// Stopped chat, live chat and the managed terminal share one send lock. It
// survives navigation, but never a restart or a permanent session deletion.
export function useMessageDraft(session: string | null, terminalId: string) {
  const scope = useDraftScope();
  const savedKey = session && scope ? storageKey(scope, session) : null;
  const key = session ? stateKey(session) : "terminal." + terminalId + ".messageDraft";
  const read = (): State => {
    if (scope === undefined) return waiting;
    const current = viewState.get(key) as State | undefined;
    if (current) return current;
    const state = { draft: savedKey ? restore(savedKey) : emptyMessage, busy: false, error: "" };
    viewState.set(key, state);
    return state;
  };
  const state = useSyncExternalStore(subscribe, read);
  const update = (next: State) => {
    if (savedKey && next.draft !== read().draft) persist(savedKey, next.draft);
    viewState.set(key, next);
    listeners.forEach(notify => notify());
  };
  const change = (draft: MessageDraft) => {
    if (read() === state && !state.busy) update({ draft, busy: false, error: "" });
  };
  const run = async (action: () => Promise<MessageDraft>) => {
    if (read() !== state || state.busy) return;
    const pending = { ...state, busy: true, error: "" };
    update(pending);
    try {
      const draft = await action();
      if (viewState.get(key) !== pending) return;
      update({ draft, busy: false, error: "" });
      return true;
    } catch (error) {
      if (viewState.get(key) === pending) update({ ...state, error: String(error) });
    }
  };
  return { ...state, change, run };
}
