import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { createContext, useCallback, useContext, useEffect, useRef, useState, type ReactNode } from "react";
import { api } from "../../api";
import { Modal, copyToClipboard } from "../../components/common";
import DialogActions from "../../components/DialogActions";
import Icon from "../../components/Icon";
import { showToast } from "../../components/Toast";
import type { TerminalMessageDelivery, TerminalNotifications, TerminalSummary } from "../../types";
import { MESSAGE_LIMIT, messageBytes } from "./messageDraft";
import { useChatCommands, type CommandScope } from "./ChatCommands";
import "./chatQueue.css";

type Entry = {
  id: string; revision: number; session_id: string; terminal_id: string; identity_revision: number;
  phase: "queued" | "held" | "sending" | "uncertain"; body: string; error?: string | null;
};
type Edit = "hold" | { resume: number } | "cancel" | "steer" | { replace: string };
type Request = { action: "list" }
  | { action: "enqueue"; terminal_id: string; identity_revision: number; body: string }
  | { action: "change"; id: string; revision: number; edit: Edit };
type Channel = {
  sessionId: string;
  pending: boolean;
  terminal?: TerminalSummary;
  update: (request: Request) => Promise<Entry[]>;
};
const Queue = createContext<Channel | null>(null);

function preview(body: string) {
  // Quotes are serialized first. Show the new instruction in the one-line
  // preview while keeping the full wire text in the editor and clipboard.
  if (!body.startsWith("> ")) return body;
  const lines = body.split(/\r?\n/);
  return lines.find(line => line.trim() && !line.startsWith("> ")) ?? body;
}

export function usePendingChatInput() {
  return !!useContext(Queue)?.pending;
}

export function useChatQueue(sessionId: string | null, terminalId: string, notification: TerminalNotifications | null) {
  const channel = useContext(Queue);
  async function submit(body: string, delivery: TerminalMessageDelivery) {
    if (!sessionId || !notification || notification.session_id !== sessionId || notification.terminal_id !== terminalId) {
      throw new Error("会话已切换，请重新确认");
    }
    const identity = notification.identity_revision;
    if (delivery === "queue" && channel?.sessionId === sessionId &&
      (channel.pending || channel.terminal?.activity?.state === "working")) {
      await channel.update({ action: "enqueue", terminal_id: terminalId, identity_revision: identity, body });
      return true;
    }
    await api.terminalSendMessage(terminalId, identity, body, delivery);
    return false;
  }
  return { submit };
}

// The backend owns the FIFO and the terminal binding. This view can unmount
// at any time. Never replay a write in response to a transport error.
export default function ChatQueue({ sessionId, commands, terminal, onSubmitted, children }: {
  sessionId: string; commands?: CommandScope; terminal?: TerminalSummary; onSubmitted: (text: string) => void; children: ReactNode;
}) {
  const [rows, setRows] = useState<Entry[]>([]);
  const [collapsed, collapse] = useState(false);
  const [editing, setEditing] = useState<Entry>();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const seq = useRef(0);
  const update = useCallback(async (request: Request) => {
    const stamp = ++seq.current;
    const result = await invoke<Entry[]>("chat_queue", { sessionId, request });
    const latest = Array.isArray(result) ? result.filter(row => row.session_id === sessionId) : [];
    if (seq.current === stamp) setRows(latest);
    return latest;
  }, [sessionId]);
  useEffect(() => {
    if (!("__TAURI_INTERNALS__" in window)) return;
    let alive = true;
    const refresh = () => {
      if (alive) void update({ action: "list" }).catch(() => {});
    };
    const release = listen("chat-queue-changed", refresh).catch(() => undefined);
    void release.then(refresh);
    window.addEventListener("focus", refresh);
    return () => {
      alive = false;
      ++seq.current;
      void release.then(off => off?.());
      window.removeEventListener("focus", refresh);
    };
  }, [update]);
  async function change(row: Entry, edit: Edit) {
    if (busy) return;
    setBusy(true);
    setError("");
    try {
      const latest = await update({ action: "change", id: row.id, revision: row.revision, edit });
      const current = latest.find(e => e.id === row.id);
      if (edit === "hold" && current?.phase === "held") setEditing(current);
      if (edit === "steer" && !current) onSubmitted(row.body);
      if (typeof edit === "object") setEditing(undefined);
    } catch (e) {
      setError(String(e));
      void update({ action: "list" }).catch(() => {});
    } finally { setBusy(false); }
  }
  const close = () => { setEditing(undefined); setError(""); };
  const blocked = rows.some(r => r.phase === "held" || r.phase === "uncertain");
  return <Queue.Provider value={{ sessionId, terminal, pending: !!rows.length, update }}>
    {rows.length > 0 && <section aria-label="待发消息" className="chat-queue">
      <button type="button" className="btn small ghost queue-toggle" aria-expanded={!collapsed}
        onClick={() => collapse(!collapsed)} title="只在当前后台运行期间保留，终端切换后不会重发">
        <Icon name={collapsed ? "chevronRight" : "chevronDown"} />
        <span role="status">{rows.length} 条待发{blocked ? " · 需要处理" : ""}</span>
      </button>
      {!collapsed && <ol>{rows.map(row => {
        const available = terminal?.live && row.terminal_id === terminal.terminal_id &&
          terminal.identity_revision === row.identity_revision;
        const editable = available && !busy && row.phase !== "sending" && row.phase !== "uncertain";
        const waiting = row.phase === "uncertain" ? "发送结果未知，请在终端核对" :
          !available ? "原终端已关闭或切换，请复制后核对" : row.error;
        return <li key={row.id}>
          <span className="queue-phase small muted">{row.phase === "held" ? "已暂停" :
            row.phase === "sending" ? "正发送" : row.phase === "uncertain" ? "待核对" : "排队中"}</span>
          <button type="button" className="btn small ghost queue-body" title={row.body}
            onClick={() => editable && row.phase === "queued" ? void change(row, "hold") : setEditing(row)}
            disabled={busy || row.phase === "sending"}><span className="truncate">{preview(row.body)}</span></button>
          {editable && row.phase === "held" && <button type="button" className="btn small ghost icon-button"
            aria-label="继续排队" title="继续排队" onClick={() => void change(row, { resume: terminal.activity?.revision ?? 0 })}><Icon name="play" /></button>}
          {editable && <button type="button" className="btn small ghost icon-button" aria-label="编辑待发消息" title="编辑待发消息"
            onClick={() => row.phase === "held" ? setEditing(row) : void change(row, "hold")}><Icon name="edit" /></button>}
          {editable && terminal.activity?.state === "working" && <button type="button" className="btn small ghost icon-button"
            aria-label="立即插队" title="立即插队" onClick={() => void change(row, "steer")}><Icon name="arrowUp" /></button>}
          {(waiting || !available) && <button type="button" className="btn small ghost icon-button"
            aria-label="复制待发消息" title="复制待发消息" onClick={() => void copyToClipboard(row.body).then(ok =>
              showToast(ok ? "已复制" : "复制失败，请打开消息手动复制"))}><Icon name="copy" /></button>}
          <button type="button" className="btn small ghost icon-button" aria-label="移出队列" title="移出队列"
            disabled={busy || row.phase === "sending"} onClick={() => void change(row, "cancel")}><Icon name="close" /></button>
          {waiting && <span className="queue-warning small warning">{waiting}</span>}
        </li>;
      })}</ol>}
    </section>}
    {!editing && error && <div role="alert" className="small warning">{error}</div>}
    {editing && <QueueEditor entry={editing} scope={commands} error={error} busy={busy} close={close}
      editable={editing.phase === "held" && editing.terminal_id === terminal?.terminal_id &&
        editing.identity_revision === terminal.identity_revision && !!terminal.live}
      save={replace => void change(editing, { replace })} />}
    {children}
  </Queue.Provider>;
}

function QueueEditor({ entry, scope, editable, error, busy, close, save }: {
  entry: Entry; scope?: CommandScope; editable: boolean; error: string; busy: boolean; close: () => void; save: (body: string) => void;
}) {
  const [text, setText] = useState(entry.body);
  const commands = useChatCommands(editable && !busy ? scope ?? "templates" : undefined, text, setText);
  const tooLong = messageBytes(text) > MESSAGE_LIMIT;
  return <Modal title={editable ? "编辑待发消息" : "待发消息"} onClose={close} closeDisabled={busy}>
    <textarea {...commands.editor} className="queue-editor" aria-label="待发内容" rows={9} readOnly={!editable || busy} autoFocus />
    {commands.menu}
    {(error || tooLong) && <div className="small warning" role="alert">{error || "请将消息缩短至 16 KiB 以内"}</div>}
    <DialogActions>
      <button className="btn" type="button" onClick={close} disabled={busy}>{editable ? "保留原文并暂停" : "关闭"}</button>
      {editable && <button className="btn primary" type="button" disabled={busy || !text.trim() || tooLong}
        onClick={() => save(text)}>保存并排队</button>}
    </DialogActions>
  </Modal>;
}
