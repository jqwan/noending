import { useEffect, useRef, useState } from "react";
import { api } from "../../api";
import { useWriteIntent } from "../../hooks/useWriteIntent";
import { useChatCommands } from "./ChatCommands";
import { Modal, submitMessageOnEnter } from "../../components/common";
import DialogActions from "../../components/DialogActions";
import Notice from "../../components/Notice";
import Icon from "../../components/Icon";
import type { MailboxReferenceInput, WorkstreamCardData } from "../../types";

export type MailboxReferenceChoice = MailboxReferenceInput & {
  title: string;
  taskId?: string;
  taskTitle?: string;
};

function MailboxReferencePicker({ value, onChange, disabled }: {
  value: MailboxReferenceChoice | null;
  onChange: (value: MailboxReferenceChoice | null) => void;
  disabled: boolean;
}) {
  const [expanded, setExpanded] = useState(false);
  const [tasks, setTasks] = useState<WorkstreamCardData[] | null>(null);
  const [tasksLoading, setTasksLoading] = useState(false);
  const [tasksError, setTasksError] = useState("");
  const [items, setItems] = useState<{ id: string; title: string }[] | null>(null);
  const [itemsLoading, setItemsLoading] = useState(false);
  const [itemsError, setItemsError] = useState("");
  const [itemsRetry, setItemsRetry] = useState(0);
  const taskId = value?.type === "task" ? value.id : value?.taskId ?? "";
  const selectedTask = tasks?.find(task => task.id === taskId);

  async function loadTasks() {
    setTasksLoading(true);
    setTasksError("");
    try {
      const rows = await api.listWorkstreamCards("all");
      setTasks(rows.filter(task => task.visibility === "normal"));
    } catch (reason) {
      setTasksError(String(reason));
    } finally {
      setTasksLoading(false);
    }
  }

  useEffect(() => {
    if (!expanded || !taskId) {
      setItems(null);
      setItemsLoading(false);
      setItemsError("");
      return;
    }
    let current = true;
    setItems(null);
    setItemsLoading(true);
    setItemsError("");
    void api.taskRead<{ items?: { id: string; title: string }[] }>("task_get", { task_id: taskId, limit: 1 })
      .then(task => { if (current) setItems(task.items ?? []); })
      .catch(reason => { if (current) setItemsError(String(reason)); })
      .finally(() => { if (current) setItemsLoading(false); });
    return () => { current = false; };
  }, [expanded, taskId, itemsRetry]);

  function togglePicker() {
    if (disabled) return;
    if (expanded) {
      setExpanded(false);
      return;
    }
    setExpanded(true);
    if (tasks === null && !tasksLoading) void loadTasks();
  }

  function chooseTask(id: string) {
    const task = tasks?.find(row => row.id === id);
    onChange(task ? { type: "task", id: task.id, title: task.title } : null);
  }

  function chooseItem(id: string) {
    if (!selectedTask) return;
    if (!id) {
      onChange({ type: "task", id: selectedTask.id, title: selectedTask.title });
      return;
    }
    const item = items?.find(row => row.id === id);
    if (item) onChange({ type: "item", id: item.id, taskId: selectedTask.id, taskTitle: selectedTask.title, title: item.title });
  }

  const summary = value?.type === "item"
    ? `${value.taskTitle ?? "任务"} · ${value.title}`
    : value?.title;

  return <section className="mailbox-reference-control">
    <div className="mailbox-reference-summary">
      <button type="button" className="btn ghost small" aria-expanded={expanded}
        disabled={disabled} onClick={togglePicker}>关联任务或事项</button>
      {value && <span className="badge mailbox-reference-choice">{value.type === "item" ? "关联事项" : "关联任务"} · {summary}</span>}
      {value && <button type="button" className="btn ghost small" aria-label="移除关联" disabled={disabled}
        onClick={() => onChange(null)}>移除</button>}
    </div>
    {expanded && <div className="mailbox-reference-picker">
      {tasksLoading && <span role="status" className="small muted">正在读取本机任务…</span>}
      {tasksError && <div role="alert" className="small warning">{tasksError}
        <button type="button" className="btn ghost small" onClick={() => void loadTasks()}>重试</button>
      </div>}
      {tasks && <label className="mailbox-reference-field">
        <span>任务</span>
        <select aria-label="关联任务" value={taskId} disabled={disabled} onChange={event => chooseTask(event.target.value)}>
          <option value="">选择任务</option>
          {tasks.map(task => <option key={task.id} value={task.id}>{task.title}</option>)}
        </select>
      </label>}
      {tasks?.length === 0 && <span className="small muted">暂无可关联任务</span>}
      {selectedTask && <label className="mailbox-reference-field">
        <span>事项</span>
        <select aria-label="关联事项" value={value?.type === "item" && value.taskId === taskId ? value.id : ""}
          disabled={disabled || itemsLoading || !!itemsError} onChange={event => chooseItem(event.target.value)}>
          <option value="">仅关联任务</option>
          {items?.map(item => <option key={item.id} value={item.id}>{item.title}</option>)}
        </select>
      </label>}
      {itemsLoading && <span role="status" className="small muted">正在读取任务事项…</span>}
      {itemsError && <div role="alert" className="small warning">{itemsError}
        <button type="button" className="btn ghost small" onClick={() => setItemsRetry(retry => retry + 1)}>重试</button>
      </div>}
      {selectedTask && items?.length === 0 && !itemsLoading && <span className="small muted">该任务没有事项</span>}
    </div>}
  </section>;
}

export function MailboxCompose({ localTemplates, body, onChange, onSend, onClose, disabled, busy = false, error, reference, onReferenceChange }: {
  localTemplates?: boolean; body: string; onChange: (text: string) => void; onSend: () => void; onClose: () => void;
  disabled?: boolean; busy?: boolean; error?: string;
  reference?: MailboxReferenceChoice | null; onReferenceChange?: (reference: MailboxReferenceChoice | null) => void;
}) {
  const commands = useChatCommands(localTemplates && !busy ? "templates" : undefined, body, onChange, { onKeyDown: submitMessageOnEnter });
  const oversize = new TextEncoder().encode(body).length > 16384;
  return <Modal title="写信" closeDisabled={busy} onClose={onClose}>
    <form onSubmit={event => { event.preventDefault(); if (!disabled && !busy && body.trim() && !oversize) onSend(); }}>
      <textarea {...commands.editor} data-dialog-autofocus aria-label="信件正文" disabled={busy}
        placeholder={localTemplates ? "以用户身份写信，输入 / 选择本机指令模板…" : "以用户身份写给当前会话…"} />
      {commands.menu}
      {onReferenceChange && <MailboxReferencePicker value={reference ?? null} onChange={onReferenceChange} disabled={!!disabled || busy} />}
      {oversize && <Notice>来信不得超过 16 KiB。</Notice>}
      {error && <Notice>{error}</Notice>}
      <DialogActions>
        <button className="btn" type="button" disabled={busy} onClick={onClose}>取消</button>
        <button className="btn primary" type="submit" disabled={disabled || busy || !body.trim() || oversize}>{busy ? "发送中…" : "发信"}</button>
      </DialogActions>
    </form>
  </Modal>;
}

export default function MailboxWriteButton({ sessionId, disabled, onSent }: {
  sessionId: string; disabled?: boolean; onSent?: () => void;
}) {
  const [open, setOpen] = useState(false);
  const [body, setBody] = useState("");
  const [reference, setReference] = useState<MailboxReferenceChoice | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const sending = useRef(false);
  const write = useWriteIntent();
  async function send() {
    if (sending.current || disabled) return;
    sending.current = true; setBusy(true); setError("");
    try {
      const refs: MailboxReferenceInput[] | undefined = reference ? [{ type: reference.type, id: reference.id }] : undefined;
      await write([sessionId, body, refs ?? null], requestId => refs
        ? api.mailboxSend(sessionId, body, requestId, refs)
        : api.mailboxSend(sessionId, body, requestId));
      setBody(""); setReference(null); setOpen(false); onSent?.();
    } catch (e) { setError(String(e)); }
    finally { sending.current = false; setBusy(false); }
  }
  return <>
    <button type="button" className="btn ghost icon-button small" title="写信" aria-label="写信" disabled={disabled} onClick={() => setOpen(true)}><Icon name="chatPlus" /></button>
    {open && <MailboxCompose localTemplates body={body} onChange={setBody} onSend={() => void send()} disabled={disabled}
      busy={busy} error={error} reference={reference} onReferenceChange={setReference}
      onClose={() => { if (!sending.current) setOpen(false); }} />}
  </>;
}


export function RemoteMailboxWriteButton({ sessionId, disabled, intents, drafts, sent, localTemplates }: {
  localTemplates?: boolean;
  sessionId: string; disabled: boolean;
  intents: ReturnType<typeof import("../../mobile/intent").useIntent>;
  drafts: Map<string, string>; sent: Map<string, string>;
}) {
  const key = "mail:" + sessionId;
  const [open, setOpen] = useState(false);
  const [body, setBody] = useState(() => drafts.get(key) ?? "");
  const pending = intents.record?.target === sessionId && intents.record.action === "send";
  const completed = intents.completed;
  const sentBody = useRef<string>();
  useEffect(() => {
    if (completed?.target !== sessionId || completed.action !== "send") return;
    if (body === sentBody.current) setBody("");
    setOpen(false);
  }, [completed]);
  const change = (text: string) => {
    setBody(text);
    if (text) drafts.set(key, text); else drafts.delete(key);
  };
  const send = () => {
    if (disabled || intents.record || !intents.start(sessionId, "send", body)) return;
    sentBody.current = body;
    sent.set(key, body);
  };
  return <>
    <button type="button" className="btn ghost icon-button small" title="写信" aria-label="写信" disabled={disabled || !!intents.record}
      onClick={() => setOpen(true)}><Icon name="chatPlus" /></button>
    {open && <MailboxCompose localTemplates={localTemplates} body={body} onChange={change} onSend={send}
      disabled={disabled || !!intents.record} busy={pending && intents.phase === "sending"}
      error={pending ? intents.notice : undefined} onClose={() => setOpen(false)} />}
  </>;
}
