import MailId from "../../components/MailId";
import { useWriteIntent } from "../../hooks/useWriteIntent";
import { DetailLoading, DetailSection } from "../../components/DetailSection";
import Notice from "../../components/Notice";
import CustomSelect from "../../components/CustomSelect";
import { useCallback, useEffect, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { api } from "../../api";
import type { MailboxMessage, MailboxPage } from "../../types";
import { DeviceMark } from "../workspaces/linked";
import Icon from "../../components/Icon";
import { copyToClipboard, Modal } from "../../components/common";
import { formatDateTime } from "./SessionTable";
import type { Route } from "../../app/routes";
import { sessionDisplayTitle } from "./sessionDisplay";
import { showToast } from "../../components/Toast";

import { mailboxes } from "./mailboxResources";
import { dispatchNoticeLabel, mailKindLabel, remoteOrigin } from "./mailboxOrigin";
import { contactLabel, recipientOptions, useWorkspaceMail, WorkspaceMailProvider, WorkspaceReceipts } from "./WorkspaceMail";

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
function LocalUserLabel() {
  return <bdi className="mailbox-sender-name">用户</bdi>;
}

function MailboxMetadata({ message, navigate, linked = false }: { linked?: boolean; message: MailboxMessage; navigate: (route: Route) => void }) {
  const notice = dispatchNoticeLabel(message);
  const senderId = message.sender_session_id;
  const origin = remoteOrigin(message);
  const mail = useWorkspaceMail();
  const contact = linked ? message.remote_contact : mail?.data?.contacts.find(item => item.address === senderId);
  const personal = contact?.personal && contact.address === senderId ? contact : null;
  const sender = message.sender;
  const title = sender ? sessionDisplayTitle(sender.title) : `${linked ? "会话" : "已删除会话"} ${senderId?.slice(0, 8)}`;
  const copySender = async () => {
    if (senderId) showToast(await copyToClipboard(`NoEnding ID：${senderId}`) ? "已复制会话 ID" : "复制失败");
  };
  return <span className="mailbox-history-meta">
    <span className="mailbox-history-sender">
      {notice ? <bdi className="mailbox-sender-name">{notice}</bdi> : origin && personal ? <>
        <bdi className="mailbox-sender-name" title={contactLabel(personal) + "\n" + personal.address}>
          {origin === "远程用户" ? "用户" : personal.agent_name || sessionDisplayTitle(personal.title)}
        </bdi>
        <DeviceMark name={personal.workspace} />
      </> : origin ? <>
        <span className="badge">{origin}</span>
        {contact && <bdi className="mailbox-sender-name" title={`${contactLabel(contact)}\n${contact.address}`}>{contact.workspace} · {sessionDisplayTitle(contact.title)}</bdi>}
      </> : message.origin==="user" ? <LocalUserLabel /> : !senderId || message.origin!=="local" ? <span>发件人不可用</span> : <>
        {sender ? <button type="button" className="link mailbox-sender-name" title={`${title}\nNoEnding ID：${senderId}`}
          aria-label={`打开发件会话：${title}`} onClick={() => navigate({ view: "session", sessionId: senderId, initialTitle: title, initialTool: sender.agent })}>{title}</button>
          : <span className="mailbox-sender-name" title={`NoEnding ID：${senderId}`}>{title}</span>}
        <button type="button" className="btn ghost icon-button small" aria-label="复制发件会话 ID" title="复制发件会话 ID" onClick={() => void copySender()}><Icon name="copy" /></button>
      </>}
    </span>
    <span className="mailbox-history-status">
      {mailKindLabel(message) && <span className="badge">{mailKindLabel(message)}</span>}
      <MailId id={message.id}/>
      <time dateTime={message.created_at}>{formatDateTime(message.created_at)}</time>
    </span>
    <span className="mailbox-history-state">
      {message.dispatch_answered && <span className="badge">已反馈</span>}
      {message.read_at ? <span className="badge">已读</span>
        : !message.dispatch_answered && <span className="badge accent">未读</span>}
    </span>
  </span>;
}

export function MailboxMessagePreview({ message, navigate, linked = false }: { linked?: boolean; message: MailboxMessage; navigate: (route: Route) => void }) {
  const [open, setOpen] = useState(false);
  const characters = Array.from(message.body.replace(/\s+/g, " ").trim());
  const preview = characters.slice(0, 120).join("") + (characters.length > 120 ? "…" : "");
  const openSender = (route: Route) => { setOpen(false); navigate(route); };
  return <>
    <div className="mailbox-message-item">
      <MailboxMetadata linked={linked} message={message} navigate={openSender} />
      <button type="button" className="mailbox-message-preview" aria-label={`查看来信：${preview}`} aria-haspopup="dialog" onClick={() => setOpen(true)}>
        <span className="mailbox-preview-line"><span className="mailbox-preview-text">{preview}</span><Icon name="chevronRight" /></span>
      </button>
    </div>
    {open && <Modal title="来信" onClose={() => setOpen(false)}><MailboxMessageDetail linked={linked} message={message} navigate={openSender} /></Modal>}
  </>;
}

function DispatchLink({id,navigate}: {id:string;navigate:(route:Route)=>void}) {
  const [busy,setBusy] = useState(false);
  const active = useRef(true);
  useEffect(()=>{ active.current=true; return ()=>{ active.current=false; }; },[]);
  async function open() {
    setBusy(true);
    try {
      const {items} = await api.taskRead<{items:{id:string}[]}>("task_list",{dispatch_id:id,limit:2});
      if (items.length!==1) throw new Error("找不到可访问的关联任务");
      const task_id = items[0].id;
      const round = await api.taskRead<{id:string;item_id:string}>("dispatch_get",{task_id,dispatch_id:id});
      if (round.id!==id || !round.item_id) throw new Error("无法核对调度记录");
      if (active.current) navigate({view:"workstream",workstreamId:task_id,itemId:round.item_id});
    } catch (e) {
      if (active.current) showToast(String(e));
    } finally { if (active.current) setBusy(false); }
  }
  return <button className="btn small" disabled={busy} onClick={open}>查看关联事项</button>;
}

export function MailboxMessageDetail({ message, navigate, linked = false }: { linked?: boolean; message: MailboxMessage; navigate: (route: Route) => void }) {
  const remote = remoteOrigin(message);
  const [replying, setReplying] = useState(false);
  const address = dispatchNoticeLabel(message) ? null : message.sender_session_id;
  const mail = useWorkspaceMail(!!remote && !!address && !linked && !replying);
  const contact = mail?.data?.contacts.find(item => item.address === address);
  return <div className="mailbox-message-detail">
    <MailboxMetadata linked={linked} message={message} navigate={navigate} />
    <div className="mailbox-body">{message.body}</div>
    {message.dispatch_id && <div className="mailbox-dispatch small">
      调度 ID · {message.dispatch_id}
      {!linked && !remote && <DispatchLink key={message.dispatch_id} id={message.dispatch_id} navigate={navigate}/>}
      {message.reply_to ? <p>原信 ID · <MailId id={message.reply_to} label="原信 ID"/></p> : <p>{message.dispatch_answered
        ? "已按原信反馈。如需补充，请在收件会话中继续回复这封信。"
        : "请在收件会话中按此原信回报，普通发信不会关联本轮调度。"}</p>}
      {!linked && !remote && <button className="btn small" onClick={()=>navigate({view:"session",sessionId:message.recipient_session_id,entry:"conversation"})}>前往收件会话</button>}
    </div>}
    {address && <div className="mailbox-message-ids small muted">
      <div>{remote ? "远程回信地址" : "发件会话 ID"}：<span className="mono">{address}</span></div>
    </div>}
    {remote && address && !linked && <div className="mailbox-reply">
      {mail?.session !== message.recipient_session_id ? <span className="small muted">收件会话尚未确认，暂时无法回信。</span>
        : mail.error ? <Notice>{mail.error}</Notice> : !mail.data ? <span className="small muted">正在核对回信地址…</span>
        : !contact ? <span className="small muted">回信地址已不可用，请检查对方是否在线、会话是否可用。</span>
          : <button className="btn small" onClick={() => setReplying(true)}>回复远程来信</button>}
      {replying && address && <MailboxComposer sessionId={message.recipient_session_id} replyTo={address}
        onClose={() => setReplying(false)} onSent={() => setReplying(false)} />}
    </div>}
  </div>;
}

interface MailboxHistoryProps { sessionId: string; navigate: (route: Route) => void }

export function MailboxHistory(props: MailboxHistoryProps) {
  return <MailboxHistoryContent key={props.sessionId} {...props} />;
}

export function MailboxComposer({ sessionId, replyTo, onClose, onSent, localRecipient, localUnavailable, expectedAgentId }: {
  expectedAgentId?: string;
  localRecipient?: string; localUnavailable?: boolean;
  sessionId: string; replyTo?: string; onClose: () => void; onSent: () => void;
}) {
  const mail = useWorkspaceMail(true);
  const [filter, setFilter] = useState("");
  const [address, setAddress] = useState(replyTo ?? "");
  const contacts = mail?.session === sessionId ? mail.data?.contacts ?? [] : [];
  const contact = contacts.find(item => item.address === address);
  const query = filter.trim().toLowerCase();
  const matches = query ? contacts.filter(item => item.address === address ||
    [contactLabel(item), item.address, item.agent_id].join(" ").toLowerCase().includes(query)) : contacts;
  const recipient = contact ? `${contactLabel(contact)}\n${contact.address}` : undefined;
  const [body, setBody] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const sendIntent = useWriteIntent();
  const sending = useRef(false);
  const active = useRef(true);
  const oversize = !!address && new TextEncoder().encode(body).length > 16384;
  const unavailable = !!address && (!contact || !!mail?.error);
  const canSend = !!body.trim() && !oversize && !unavailable && !localUnavailable;
  useEffect(() => { active.current = true; return () => { active.current = false; }; }, []);
  const send = async () => {
    if (sending.current || !canSend) return;
    sending.current = true; setBusy(true); setError("");
    try {
      if (address) {
        if (!contact || !mail) return;
        const queued = await api.workspaceSend(sessionId, address, body);
        if (!active.current) return;
        mail.queued(queued, contact);
        showToast("已加入待投递队列，可在投递记录中查看回执。");
      } else {
        await sendIntent([sessionId,body,expectedAgentId], requestId =>
          api.mailboxSend(sessionId,body,requestId,expectedAgentId));
      }
      if (active.current) onSent();
    } catch (e) {
      if (active.current) setError(String(e));
    } finally {
      sending.current = false;
      if (active.current) setBusy(false);
    }
  };
  return <Modal title={replyTo ? "回复远程来信" : "写信"} closeDisabled={busy} onClose={() => { if (!sending.current) onClose(); }}>
    <form className="mailbox-compose mailbox-history-compose" onSubmit={e => { e.preventDefault(); void send(); }}>
      {localRecipient && <div className="dialog-field">
        <strong>收件人 · <bdi>{localRecipient}</bdi></strong>
        <span className="mono muted small">{sessionId}</span>
        {localUnavailable && <Notice tone="warning">该联系会话已变更，请重新选择。</Notice>}
      </div>}
      {!localRecipient && !replyTo && (!!contacts.length || !!address) && <div className="dialog-field">
        <span className="small muted">收件人</span>
        {(contacts.length > 12 || filter) && <input type="search" aria-label="筛选收件人" placeholder="按设备、智能体、项目、会话或 ID 筛选"
          value={filter} disabled={busy} onChange={event => setFilter(event.target.value)} />}
        <CustomSelect ariaLabel="收件人" value={address} disabled={busy} title={recipient}
          placeholder="原收件人已不可用" onChange={value => { setAddress(value); setError(""); }}
          options={recipientOptions(matches)} />
      </div>}
      {contact && <div className="mailbox-return-route">
        {replyTo && <strong title={recipient}>收件人 · <bdi>{contactLabel(contact)}</bdi></strong>}
        <p className="small muted">以本机用户身份发信，回信寄到<span title={sessionId}>本次会话（{sessionId.slice(0, 8)}）</span>。</p>
        {!contact.online && <p className="small muted">对方离线，联机后投递。</p>}
      </div>}
      {localRecipient ? null : mail?.error ? <Notice tone="warning">无法更新远程收件人。{mail.error} <button type="button" className="btn small" onClick={() => void mail.refresh()}>重试</button></Notice>
        : unavailable ? <Notice>原收件人已不可用，信件未发送。</Notice>
        : !contacts.length && mail?.data && <p className="muted small">要向其他工作区写信，请先在「设置 → 远程联机 → 工作区互联」共享双方的会话。</p>}
      <textarea aria-label="信件正文" placeholder={address ? "写给对方信箱，正文不会直接输入终端" : localRecipient ? "写信内容" : "写给本次对话"} value={body} disabled={busy} onChange={e => setBody(e.target.value)} />
      {oversize && <Notice>远程信件正文不得超过 16 KiB。</Notice>}
      {error && <Notice role="alert" >{error}</Notice>}
      <div className="mailbox-compose-actions"><button type="submit" className="btn primary" disabled={busy || !canSend}>{busy ? "发送中…" : address ? "发送到远程信箱" : "发信"}</button></div>
    </form>
  </Modal>;
}

export function MailboxWriteButton({ sessionId, disabled, onSent }: { sessionId: string | null; disabled?: boolean; onSent: () => void }) {
  return <MailboxWriteAction key={sessionId ?? ""} sessionId={sessionId} disabled={disabled} onSent={onSent} />;
}
function MailboxWriteAction({ sessionId, disabled, onSent }: { sessionId: string | null; disabled?: boolean; onSent: () => void }) {
  const [composing, setComposing] = useState(false);
  return <>
    {sessionId && <WorkspaceReceipts />}
    <button type="button" className="btn small ghost icon-button" title="写信" aria-label="写信" disabled={!sessionId || disabled} onClick={() => setComposing(true)}><Icon name="chatPlus" /></button>
    {composing && sessionId && <MailboxComposer sessionId={sessionId} onClose={() => setComposing(false)} onSent={() => { setComposing(false); onSent(); }} />}
  </>;
}

function MailboxHistoryContent({ sessionId, navigate }: MailboxHistoryProps) {
  const { page, error, more, refresh } = useMailboxMessages(sessionId, "all");
  return <WorkspaceMailProvider session={sessionId} latest={page?.items[0]?.id}>
    <MailboxList sessionId={sessionId} page={page} error={error} more={more} navigate={navigate}
      actions={<MailboxWriteButton sessionId={sessionId} onSent={() => void refresh()} />} />
  </WorkspaceMailProvider>;
}

export function MailboxList({ sessionId, page, error, more, navigate, actions, linked, disabled }: MailboxHistoryProps & {
  page?: MailboxPage | null; error: string; more: () => void; actions: React.ReactNode;
  linked?: boolean; disabled?: boolean;
}) {
  return <DetailSection sectionId="mailbox" label="对话信箱" className="mailbox-history" title={<><Icon name="inbox" /><span>信箱{page ? `（${page.total}）` : ""}</span></>} actions={actions} status={<>
      {error && <div role="alert" className="badge warn mailbox-history-error">{error}</div>}
    </>}>


    {!page && !error && <DetailLoading>正在读取信箱…</DetailLoading>}
    <div className="mailbox-history-list detail-scroll" role="region" aria-label="来信列表" tabIndex={0}>
      {page?.items.map(m => <article className="mailbox-history-entry" key={`${sessionId}:${m.id}`}>
        <MailboxMessagePreview linked={linked} message={m} navigate={navigate} />
      </article>)}
      {page?.items.length === 0 && <div className="l1-none">暂无来信</div>}
      {page?.next_cursor != null && <div className="mailbox-history-footer"><button className="btn small ghost" disabled={disabled} onClick={() => void more()}>加载更多</button></div>}
    </div>
    </DetailSection>;
}
