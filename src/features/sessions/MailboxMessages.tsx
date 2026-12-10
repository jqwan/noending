import { DetailLoading, DetailSection } from "../../components/DetailSection";
import Notice from "../../components/Notice";
import { useCallback, useEffect, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { api } from "../../api";
import type { MailboxMessage } from "../../types";
import Icon from "../../components/Icon";
import { copyToClipboard, Modal } from "../../components/common";
import { formatDateTime } from "./SessionTable";
import type { Route } from "../../app/routes";
import { sessionDisplayTitle } from "./sessionDisplay";
import { showToast } from "../../components/Toast";

import { mailboxes } from "./mailboxResources";

export function useMailboxMessages(session: string | null, filter: "all" | "unread") {
  const resource = mailboxes[filter];
  const page = resource.useValue(session ?? "") ?? null;
  const [error, setError] = useState("");
  const request = useRef(0);
  const refresh = useCallback(async () => {
    const token = ++request.current;
    if (!session) return;
    try { await resource.refresh(session); if (request.current === token) setError(""); }
    catch (e) { if (request.current === token) setError(String(e)); }
  }, [session, resource]);
  const more = async () => {
    if (!session || page?.next_cursor == null) return;
    const token = ++request.current;
    try {
      const next = await api.mailboxList(session, filter, page.next_cursor);
      if (request.current === token) resource.set(session, { ...next, items: [...(resource.get(session)?.items ?? []), ...next.items] });
    } catch (e) { if (request.current === token) setError(String(e)); }
  };
  useEffect(() => {
    let active = true;
    const stops: (() => void)[] = [];
    void refresh();
    void Promise.all(["mailbox-changed", "cli-data-changed"].map(name => listen(name, () => { if (active) void refresh(); })
      .then(stop => { if (active) stops.push(stop); else stop(); }))).then(() => { if (active) void refresh(); })
      .catch(e => { if (active) setError(String(e)); });
    return () => { active = false; ++request.current; stops.forEach(stop => stop()); };
  }, [refresh]);
  return { page, error, refresh, more };
}
function MailboxMetadata({ message, navigate }: { message: MailboxMessage; navigate: (route: Route) => void }) {
  const senderId = message.sender_session_id;
  const sender = message.sender;
  const title = sender ? sessionDisplayTitle(sender.title) : `已删除会话 ${senderId?.slice(0, 8)}`;
  const copySender = async () => {
    if (senderId) showToast(await copyToClipboard(`NoEnding ID：${senderId}`) ? "已复制会话 ID" : "复制失败");
  };
  return <span className="mailbox-history-meta">
    <span className="mailbox-history-sender">
      {!senderId ? <span>用户</span> : <>
        {sender ? <button type="button" className="link mailbox-sender-name" title={`${title}\nNoEnding ID：${senderId}`}
          aria-label={`打开发件会话：${title}`} onClick={() => navigate({ view: "session", sessionId: senderId, initialTitle: title, initialTool: sender.agent })}>{title}</button>
          : <span className="mailbox-sender-name" title={`NoEnding ID：${senderId}`}>{title}</span>}
        <button type="button" className="btn ghost icon-button small" aria-label="复制发件会话 ID" title="复制发件会话 ID" onClick={() => void copySender()}><Icon name="copy" /></button>
      </>}
    </span>
    <span className="mailbox-history-status">
      <time dateTime={message.created_at}>{formatDateTime(message.created_at)}</time>
      <span className={`badge${message.read_at ? "" : " accent"}`}>{message.read_at ? "已读" : "未读"}</span>
    </span>
  </span>;
}

export function MailboxMessagePreview({ message, navigate }: { message: MailboxMessage; navigate: (route: Route) => void }) {
  const [open, setOpen] = useState(false);
  const characters = Array.from(message.body.replace(/\s+/g, " ").trim());
  const preview = characters.slice(0, 120).join("") + (characters.length > 120 ? "…" : "");
  const openSender = (route: Route) => { setOpen(false); navigate(route); };
  return <>
    <div className="mailbox-message-item">
      <MailboxMetadata message={message} navigate={openSender} />
      <button type="button" className="mailbox-message-preview" aria-label={`查看来信：${preview}`} aria-haspopup="dialog" onClick={() => setOpen(true)}>
        <span className="mailbox-preview-line"><span className="mailbox-preview-text">{preview}</span><Icon name="chevronRight" /></span>
      </button>
    </div>
    {open && <Modal title="来信" onClose={() => setOpen(false)}><MailboxMessageDetail message={message} navigate={openSender} /></Modal>}
  </>;
}

export function MailboxMessageDetail({ message, navigate }: { message: MailboxMessage; navigate: (route: Route) => void }) {
  return <div className="mailbox-message-detail">
    <MailboxMetadata message={message} navigate={navigate} />
    <div className="mailbox-body">{message.body}</div>
    <div className="mailbox-message-ids small muted">
      {message.sender_session_id && <div>发件会话 ID：<span className="mono">{message.sender_session_id}</span></div>}
      <div>来信 ID：<span className="mono">{message.id}</span></div>
    </div>
  </div>;
}

interface MailboxHistoryProps { sessionId: string; navigate: (route: Route) => void }

export function MailboxHistory(props: MailboxHistoryProps) {
  return <MailboxHistoryContent key={props.sessionId} {...props} />;
}

function MailboxComposer({ sessionId, onClose, onSent }: { sessionId: string; onClose: () => void; onSent: () => void }) {
  const [body, setBody] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const sending = useRef(false);
  const active = useRef(true);
  useEffect(() => { active.current = true; return () => { active.current = false; }; }, []);
  const send = async () => {
    if (sending.current || !body.trim()) return;
    sending.current = true; setBusy(true); setError("");
    try {
      await api.mailboxSend(sessionId, body);
      if (active.current) onSent();
    } catch (e) {
      if (active.current) setError(String(e));
    } finally {
      sending.current = false;
      if (active.current) setBusy(false);
    }
  };
  return <Modal title="写信" onClose={() => { if (!sending.current) onClose(); }}>
    <form className="mailbox-compose mailbox-history-compose" onSubmit={e => { e.preventDefault(); void send(); }}>
      <textarea aria-label="信件正文" placeholder="写给本次对话" value={body} disabled={busy} onChange={e => setBody(e.target.value)} />
      {error && <Notice role="alert" >{error}</Notice>}
      <div className="mailbox-compose-actions"><button type="submit" className="btn primary" disabled={busy || !body.trim()}>{busy ? "发送中…" : "发信"}</button></div>
    </form>
  </Modal>;
}

export function MailboxWriteButton({ sessionId, disabled, onSent }: { sessionId: string | null; disabled?: boolean; onSent: () => void }) {
  return <MailboxWriteAction key={sessionId ?? ""} sessionId={sessionId} disabled={disabled} onSent={onSent} />;
}
function MailboxWriteAction({ sessionId, disabled, onSent }: { sessionId: string | null; disabled?: boolean; onSent: () => void }) {
  const [composing, setComposing] = useState(false);
  return <>
    <button type="button" className="btn small ghost icon-button" title="写信" aria-label="写信" disabled={!sessionId || disabled} onClick={() => setComposing(true)}><Icon name="chatPlus" /></button>
    {composing && sessionId && <MailboxComposer sessionId={sessionId} onClose={() => setComposing(false)} onSent={() => { setComposing(false); onSent(); }} />}
  </>;
}

function MailboxHistoryContent({ sessionId, navigate }: MailboxHistoryProps) {
  const { page, error, more, refresh } = useMailboxMessages(sessionId, "all");
  return <DetailSection sectionId="mailbox" label="对话信箱" className="mailbox-history" title={<><Icon name="inbox" /><span>信箱{page ? `（${page.total}）` : ""}</span></>} actions={<>
    <MailboxWriteButton sessionId={sessionId} onSent={() => void refresh()} />
  </>} status={<>
      {error && <div role="alert" className="badge warn mailbox-history-error">{error}</div>}
    </>}>


    {!page && !error && <DetailLoading>正在读取信箱…</DetailLoading>}
    <div className="mailbox-history-list detail-scroll" role="region" aria-label="来信列表" tabIndex={0}>
      {page?.items.map(m => <article className="mailbox-history-entry" key={`${sessionId}:${m.id}`}>
        <MailboxMessagePreview message={m} navigate={navigate} />
      </article>)}
      {page?.items.length === 0 && <div className="l1-none">暂无来信</div>}
      {page?.next_cursor != null && <div className="mailbox-history-footer"><button className="btn small ghost" onClick={() => void more()}>加载更多</button></div>}
    </div>
  </DetailSection>;
}
