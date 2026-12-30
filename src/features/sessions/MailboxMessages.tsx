import MailboxWriteButton from "./MailboxCompose";
import MailId from "../../components/MailId";
import { DetailLoading, DetailSection } from "../../components/DetailSection";
import { useCallback, useEffect, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { api } from "../../api";
import type { MailboxMessage, MailboxPage, MailboxReference } from "../../types";
import { DeviceMark } from "../workspaces/linked";
import Icon from "../../components/Icon";
import { copyToClipboard, Modal } from "../../components/common";
import { formatDateTime } from "./SessionTable";
import type { Route } from "../../app/routes";
import { sessionDisplayTitle } from "./sessionDisplay";
import { showToast } from "../../components/Toast";

import { mailboxes } from "./mailboxResources";
import MailboxFilters from "./MailboxFilters";
import { type MailFilter, emptyMailbox, noEndingSender, mailLabel, mailState, remoteOrigin } from "./mailboxOrigin";
import { contactLabel, useWorkspaceMail, WorkspaceMailProvider, WorkspaceReceipts } from "./WorkspaceMail";

function referenceRoute(reference: MailboxReference): Route | null {
  const initialTitle = reference.title?.trim() || undefined;
  if (reference.type === "task") {
    return { view: "workstream", workstreamId: reference.id, ...(initialTitle && { initialTitle }) };
  }
  if (!reference.task_id) return null;
  if (reference.type === "item") {
    const itemId = reference.item_id ?? reference.id;
    return { view: "workstream", workstreamId: reference.task_id, itemId };
  }
  return { view: "workstream", workstreamId: reference.task_id, dispatchId: reference.id,
    ...(reference.item_id && { itemId: reference.item_id }) };
}

// Only hide a parent when this same letter links to a more precise destination.
// Keep sibling items and separate rounds, even when their titles match.
function visibleReferences(refs: MailboxReference[]) {
  const parentTasks = new Set<string>();
  const dispatchedItems = new Set<string>();
  for (const ref of refs) {
    if (ref.type !== "task" && ref.task_id) parentTasks.add(ref.task_id);
    if (ref.type === "dispatch" && ref.task_id && ref.item_id) dispatchedItems.add(ref.item_id);
  }
  return refs.filter(ref => {
    if (ref.type === "task") return !parentTasks.has(ref.id);
    if (ref.type === "item") return !dispatchedItems.has(ref.item_id ?? ref.id);
    return true;
  });
}

function MailboxReferenceTag({ reference, navigate, linkable = true }: {
  reference: MailboxReference; navigate: (route: Route) => void; linkable?: boolean;
}) {
  const label = reference.type === "task" ? "任务" : reference.type === "item" ? "事项" : "派工";
  const name = reference.title?.trim();
  const title = name || `关联${label}`;
  const round = reference.type === "dispatch" && reference.round ? `第 ${reference.round} 轮` : "";
  const destination = round ? `${title} · ${round}` : title;
  const hint = reference.task_title ? `${reference.task_title} › ${destination}` : destination;
  const content = <>
    <span className="truncate">{round || !name ? title : `${label} · ${title}`}</span>
    {round && <span className="mailbox-reference-round"> · {round}</span>}
  </>;
  const route = linkable ? referenceRoute(reference) : null;
  return route
    ? <button type="button" className="badge mailbox-reference-link" aria-label={`打开关联${label}：${destination}`}
        title={hint} onClick={() => navigate(route)}>{content}</button>
    : <span className="badge mailbox-reference-tag" title={hint}>{content}</span>;
}

export function useMailboxMessages(session: string | null) {
  const [filter, setFilter] = useState<MailFilter>("all");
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
    setError("");
    void Promise.all(["mailbox-changed", "cli-data-changed"].map(name => listen(name, () => { if (active) void refresh(); })
      .then(stop => { if (active) stops.push(stop); else stop(); }))).then(() => { if (active) void refresh(); })
      .catch(e => { if (active) { void refresh(); setError(String(e)); } });
    return () => { active = false; ++request.current; stops.forEach(stop => stop()); };
  }, [refresh]);
  return { page, error, refresh, more, filter, setFilter };
}
function MailboxMetadata({ message, navigate, linked = false }: { linked?: boolean; message: MailboxMessage; navigate: (route: Route) => void }) {
  const notice = noEndingSender(message);
  const label = mailLabel(message);
  const state = mailState(message);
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
      {senderId === "user" ? <bdi className="mailbox-sender-name">用户</bdi> : notice ? <bdi className="mailbox-sender-name">{notice}</bdi> : origin && personal ? <>
        <bdi className="mailbox-sender-name" title={contactLabel(personal) + "\n" + personal.address}>
          {personal.agent_name || sessionDisplayTitle(personal.title)}
        </bdi>
        <DeviceMark name={personal.workspace} />
      </> : origin ? <>
        <span className="badge">{origin}</span>
        {contact && <bdi className="mailbox-sender-name" title={`${contactLabel(contact)}\n${contact.address}`}>{contact.workspace} · {sessionDisplayTitle(contact.title)}</bdi>}
      </> : !senderId ? <span>发件人不可用</span> : <>
        {sender ? <button type="button" className="link mailbox-sender-name" title={`${title}\nNoEnding ID：${senderId}`}
          aria-label={`打开发件会话：${title}`} onClick={() => navigate({ view: "session", sessionId: senderId, initialTitle: title, initialTool: sender.agent })}>{title}</button>
          : <span className="mailbox-sender-name" title={`NoEnding ID：${senderId}`}>{title}</span>}
        <button type="button" className="btn ghost icon-button small" aria-label="复制发件会话 ID" title="复制发件会话 ID" onClick={() => void copySender()}><Icon name="copy" /></button>
      </>}
    </span>
    <span className="mailbox-history-status">
      {label && <span className="badge">{label}</span>}
      <MailId id={message.id}/>
      <time dateTime={message.created_at}>{formatDateTime(message.created_at)}</time>
    </span>
    <span className="mailbox-history-state">
      <span className={["未读", "待回复"].includes(state) ? "badge accent" : "badge"}>{state}</span>
    </span>
    {!!message.refs?.length && <span className="mailbox-references">
      {visibleReferences(message.refs).map(reference => <MailboxReferenceTag key={`${reference.type}:${reference.id}`} reference={reference} navigate={navigate}
        linkable={!linked && !message.sender_session_id.startsWith("peer:")} />)}
    </span>}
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
      <button type="button" className="mailbox-message-preview" aria-label={`查看来信：${message.subject ? message.subject + "，" : ""}${preview}`} aria-haspopup="dialog" onClick={() => setOpen(true)}>
        {message.subject && <span className="mailbox-subject">{message.subject}</span>}
        <span className="mailbox-preview-line"><span className="mailbox-preview-text">{preview}</span><Icon name="chevronRight" /></span>
      </button>
    </div>
    {open && <Modal title="来信" onClose={() => setOpen(false)}><MailboxMessageDetail linked={linked} message={message} navigate={openSender} /></Modal>}
  </>;
}

export function MailboxMessageDetail({ message, navigate, linked = false }: { linked?: boolean; message: MailboxMessage; navigate: (route: Route) => void }) {
  const remote = remoteOrigin(message);
  const address = noEndingSender(message) || message.sender_session_id === "user" ? null : message.sender_session_id;
  const original = message.reply_to;
  return <div className="mailbox-message-detail">
    <MailboxMetadata linked={linked} message={message} navigate={navigate} />
    {message.subject && <div className="mailbox-subject">{message.subject}</div>}
    <div className="mailbox-body">{message.body}</div>
    {address && <div className="mailbox-message-ids small muted">
      <div>{remote ? "远程回信地址" : "发件会话 ID"}：<span className="mono">{address}</span></div>
    </div>}
    {original && <div className="small muted">原信 ID · <MailId id={original} label="原信 ID"/></div>}
  </div>;
}

interface MailboxHistoryProps { readOnly?: boolean; sessionId: string; navigate: (route: Route) => void }

export function MailboxHistory(props: MailboxHistoryProps) {
  return <MailboxHistoryContent key={props.sessionId} {...props} />;
}

function MailboxHistoryContent({ sessionId, navigate, readOnly }: MailboxHistoryProps) {
  const { page, error, more, refresh, filter, setFilter } = useMailboxMessages(sessionId);
  return <WorkspaceMailProvider session={sessionId} latest={page?.items[0]?.id}>
    <MailboxList sessionId={sessionId} page={page} filter={filter} setFilter={setFilter} error={error} more={more} navigate={navigate}
      actions={<><WorkspaceReceipts /><MailboxWriteButton sessionId={sessionId} disabled={readOnly} onSent={() => void refresh()} /></>} />
  </WorkspaceMailProvider>;
}

export function MailboxList({ sessionId, page, error, more, navigate, actions, linked, disabled, filter, setFilter }: MailboxHistoryProps & {
  filter: MailFilter; setFilter: (filter: MailFilter) => void;
  page?: MailboxPage | null; error: string; more: () => void; actions?: React.ReactNode;
  linked?: boolean; disabled?: boolean;
}) {
  return <DetailSection sectionId="mailbox" label="对话信箱" className="mailbox-history" title={<><Icon name="inbox" /><span>信箱{page ? `（${page.total}）` : ""}</span></>} actions={actions} status={<>
      {error && <div role="alert" className="badge warn mailbox-history-error">{error}</div>}
    </>}>
    <MailboxFilters unread={page?.unread} value={filter} onChange={setFilter} />
    {!page && !error && <DetailLoading>正在读取信箱…</DetailLoading>}
    <div key={filter} className="mailbox-history-list detail-scroll" role="region" aria-label="来信列表" tabIndex={0}>
      {page?.items.map(m => <article className="mailbox-history-entry" key={`${sessionId}:${m.id}`}>
        <MailboxMessagePreview linked={linked} message={m} navigate={navigate} />
      </article>)}
      {page?.items.length === 0 && <div className="l1-none">{emptyMailbox(filter)}</div>}
      {page?.next_cursor != null && <div className="mailbox-history-footer"><button className="btn small ghost" disabled={disabled} onClick={() => void more()}>加载更多</button></div>}
    </div>
    </DetailSection>;
}
