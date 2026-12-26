import { useEffect, useRef, useState } from "react";
import { api } from "../../api";
import { useWriteIntent } from "../../hooks/useWriteIntent";
import { Modal, submitMessageOnEnter } from "../../components/common";
import DialogActions from "../../components/DialogActions";
import Notice from "../../components/Notice";
import Icon from "../../components/Icon";

export function MailboxCompose({ body, onChange, onSend, onClose, disabled, busy = false, error }: {
  body: string; onChange: (text: string) => void; onSend: () => void; onClose: () => void;
  disabled?: boolean; busy?: boolean; error?: string;
}) {
  const oversize = new TextEncoder().encode(body).length > 16384;
  return <Modal title="写信" closeDisabled={busy} onClose={onClose}>
    <form onSubmit={event => { event.preventDefault(); if (!disabled && !busy && body.trim() && !oversize) onSend(); }}>
      <textarea data-dialog-autofocus aria-label="信件正文" value={body} disabled={busy}
        placeholder="以用户身份写给当前会话…" onChange={event => onChange(event.target.value)} onKeyDown={submitMessageOnEnter} />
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
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const sending = useRef(false);
  const write = useWriteIntent();
  async function send() {
    if (sending.current || disabled) return;
    sending.current = true; setBusy(true); setError("");
    try {
      await write([sessionId, body], requestId => api.mailboxSend(sessionId, body, requestId));
      setBody(""); setOpen(false); onSent?.();
    } catch (e) { setError(String(e)); }
    finally { sending.current = false; setBusy(false); }
  }
  return <>
    <button type="button" className="btn ghost icon-button small" title="写信" aria-label="写信" disabled={disabled} onClick={() => setOpen(true)}><Icon name="chatPlus" /></button>
    {open && <MailboxCompose body={body} onChange={setBody} onSend={() => void send()} disabled={disabled}
      busy={busy} error={error} onClose={() => { if (!sending.current) setOpen(false); }} />}
  </>;
}


export function RemoteMailboxWriteButton({ sessionId, disabled, intents, drafts, sent }: {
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
    {open && <MailboxCompose body={body} onChange={change} onSend={send}
      disabled={disabled || !!intents.record} busy={pending && intents.phase === "sending"}
      error={pending ? intents.notice : undefined} onClose={() => setOpen(false)} />}
  </>;
}
