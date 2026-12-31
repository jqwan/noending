import MailboxWriteButton from "./MailboxCompose";
import { DetailPanelBadge } from "../../components/DetailLayout";
import { DetailLoading, DetailSection } from "../../components/DetailSection";
import { useEffect, useRef, useState, type ReactNode, type RefObject } from "react";
import { api } from "../../api";
import type { MailboxMessage, TerminalMessageDelivery, TerminalNotifications } from "../../types";
import { usePanelReferences } from "../workbench/references";
import MessageBar from "./MessageBar";
import { cacheImages } from "./ChatAttachments";
import { useChatCommands, type CommandScope } from "./ChatCommands";
import { useChatQueue } from "./ChatQueue";
import { emptyMessage, fitsMessage, useMessageDraft } from "./messageDraft";
import Icon from "../../components/Icon";
import { useViewState } from "../../hooks/useViewState";
import { MailboxMessagePreview, useMailboxMessages } from "./MailboxMessages";
import { WorkspaceMailProvider, WorkspaceReceipts } from "./WorkspaceMail";
import MailboxFilters from "./MailboxFilters";
import { emptyMailbox, noEndingSender } from "./mailboxOrigin";
import type { Route } from "../../app/routes";

type TerminalProps = {
  terminalId: string;
  sessionId: string | null;
  notification: TerminalNotifications | null;
  refresh: () => Promise<void>;
};

function useTerminalAction(refresh: TerminalProps["refresh"], refreshMessages?: () => Promise<unknown>) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const pending = useRef(false);
  const run = async (fn: () => Promise<unknown>) => {
    if (pending.current) return;
    pending.current = true; setBusy(true); setError("");
    try { await fn(); }
    catch (e) { setError(String(e)); }
    finally { await Promise.allSettled([refresh(), refreshMessages?.()]); pending.current = false; setBusy(false); }
  };
  return { busy, error, run };
}

function editable(message: MailboxMessage) {
  return !message.read_at && !message.replied && (!message.type || message.type === "mail")
    && !message.dispatch_id && !message.supplement_to && !message.feedback && !message.reply_to
    && !message.sender_session_id?.startsWith("peer:") && !noEndingSender(message);
}

export default function TerminalMailbox({ terminalId, sessionId: session, notification, error: loadError, refresh, navigate, readOnly }: Omit<TerminalProps, "terminalId"> & {
  terminalId?: string;
  error: string;
  readOnly?: boolean;
  navigate: (route: Route) => void;
}) {
  // A stopped chat can still compose mail. Editing requires a matching live terminal.
  const confirmedSession = !terminalId || notification?.session_id === session ? session : null;
  const { page, error: listError, refresh: refreshMessages, more, filter, setFilter } = useMailboxMessages(session);
  const { busy, error, run } = useTerminalAction(refresh, refreshMessages);
  const [editing, setEditing] = useState<{ message: MailboxMessage; text: string } | null>(null);
  const [deleting, setDeleting] = useState<string | null>(null);
  useEffect(() => {
    if (readOnly || !terminalId || !notification || !confirmedSession || notification.managed) { setEditing(null); setDeleting(null); }
    if (page && editing && !page.items.some(m => m.id === editing.message.id && m.revision === editing.message.revision && editable(m))) setEditing(null);
    if (page && deleting && !page.items.some(m => m.id === deleting && editable(m))) setDeleting(null);
  }, [readOnly, terminalId, confirmedSession, notification, page, editing, deleting]);
  const edit = (m: MailboxMessage, body: string | null) => run(async () => {
    if (!terminalId || !notification || notification.session_id !== session || notification.managed || notification.writing) return;
    await api.mailboxEdit(terminalId, notification.identity_revision, m.id, m.revision, body);
    setEditing(null); setDeleting(null);
  });
  const managed = notification?.managed ?? false;
  const commands = useChatCommands(editing && !busy ? "templates" : undefined, editing?.text ?? "",
    text => setEditing(current => current && { ...current, text }));
  const mutable = !!terminalId && !!notification && !!confirmedSession && !readOnly && !managed && !notification?.writing;
  return <WorkspaceMailProvider session={confirmedSession} latest={page?.items[0]?.id}>
    <DetailSection sectionId="mailbox" label="信箱" className="terminal-mailbox" actions={confirmedSession && <><WorkspaceReceipts /><MailboxWriteButton key={confirmedSession} sessionId={confirmedSession} disabled={readOnly} onSent={() => void refreshMessages()} /></>} title={<><Icon name="inbox" /><span>信箱{page ? `（${page.total}）` : ""}</span></>} status={<>
      {(error || loadError || listError || notification?.error) && <p role="alert" className="small warning">{error || loadError || listError || notification?.error}</p>}
    </>}>

    {page && page.unread > 0 && <DetailPanelBadge><span className="badge" aria-label={`${page.unread} 封未读来信`}
      title={`${page.unread} 封未读来信`}>{page.unread}</span></DetailPanelBadge>}
    {!session && notification && <p className="small muted">对话就绪后可以使用信箱。</p>}
    {((!session && !notification && !loadError) || (session && !page && !listError)) && <DetailLoading>正在读取信箱…</DetailLoading>}
    {session && <MailboxFilters unread={page?.unread} value={filter} onChange={next => { setEditing(null); setDeleting(null); setFilter(next); }} />}
    <div key={filter} className="mailbox-terminal-list" role="region" aria-label="来信列表" tabIndex={0}>
    {page?.items.map(m => <article className="mailbox-item" key={`${session}:${m.id}`} aria-label={m.read_at || m.replied ? "已读来信" : "未读来信"}>
      {editing?.message.id === m.id ? <div>
        <textarea {...commands.editor} aria-label="编辑来信" disabled={busy} />
        {commands.menu}
        <div className="mailbox-actions"><button className="btn small" disabled={busy || !editing.text.trim()} onClick={() => void edit(editing.message, editing.text)}>保存</button><button className="btn small ghost" onClick={() => setEditing(null)}>取消</button></div>
      </div> : <MailboxMessagePreview message={m} navigate={navigate} />}
      {mutable && editable(m) && <div className="mailbox-actions">
          <button className="btn ghost icon-button small" aria-label="编辑消息" disabled={busy} onClick={() => { setDeleting(null); setEditing({ message: m, text: m.body }); }}><Icon name="edit" /></button>
          {deleting === m.id ? <><button className="btn small danger" disabled={busy} onClick={() => void edit(m, null)}>确认永久删除</button><button className="btn small ghost" onClick={() => setDeleting(null)}>取消</button></>
            : <button className="btn ghost icon-button small" aria-label="删除消息" disabled={busy} onClick={() => { setEditing(null); setDeleting(m.id); }}><Icon name="trash" /></button>}
      </div>}
    </article>)}
    {page?.items.length === 0 && <p className="small muted">{emptyMailbox(filter)}</p>}
    {page?.next_cursor != null && <button className="btn small" onClick={() => void more()}>加载更多</button>}
    </div>
    </DetailSection>
  </WorkspaceMailProvider>;
}

export function TerminalMessageComposer({ terminalId, sessionId: session, notification, refresh, live, inputRef, history, context, commands, sendStopped, cacheImage, stoppedReady = true, onSubmitted }: TerminalProps & {
  live: boolean;
  history?: boolean;
  commands?: CommandScope;
  context?: ReactNode;
  sendStopped?: (body: string) => Promise<void>;
  cacheImage?: (image: { mime: string; data_base64: string }) => Promise<string>;
  stoppedReady?: boolean;
  onSubmitted?: (text: string) => void;
  inputRef?: RefObject<HTMLTextAreaElement>;
}) {
  const confirmedSession = notification?.session_id === session && notification.terminal_id === terminalId ? session : null;
  const panel = usePanelReferences(live ? confirmedSession : session);
  const { busy, error, run, draft, change } = useMessageDraft(session, terminalId);
  const queue = useChatQueue(history ? session : null, terminalId, notification);
  const [delivery, setDelivery] = useViewState<TerminalMessageDelivery>(`mailbox.${session ?? terminalId}.delivery`, "queue");
  // Keep the draft and delivery mode mounted while manual input owns the terminal.
  if (!history && (!live || !notification?.managed)) return null;

  const canEdit = (!!confirmedSession || (history && !!sendStopped)) && !busy;
  const canSend = canEdit && (live
    ? !!notification?.managed && !notification.writing && !notification.waiting && notification.draft_revision == null
    : !!history && !!sendStopped && stoppedReady);
  const addImages = (files: File[], start: number, end: number) => {
    if (!canEdit) return;
    void run(async () => {
      const images = await cacheImages(files, cacheImage ?? (image => api.terminalCacheImage(terminalId, image)));
      // The compact managed-terminal bar retains insertion at the caret.
      const next = history ? { ...draft, attachments: [...draft.attachments, ...images] } : {
        ...draft, text: draft.text.slice(0, start) + images.map(item => item.path).join("\n") + draft.text.slice(end),
      };
      return fitsMessage(next) ? next : draft;
    });
  };
  return <MessageBar key={session ?? terminalId} label="发送消息" panel={panel} value={draft} change={change} delivery={delivery} setDelivery={setDelivery}
    allowFilePaths={history} commands={commands} context={context} hideMode={!live} busy={busy} disabled={!canEdit && !busy}
    disableMode={!canEdit || !live} disableSend={!canSend} inputRef={inputRef}
    addImages={live || cacheImage ? addImages : undefined} error={error || (history && live && notification && !notification.managed ? "终端处于手动接管，请先开启自动托管。"
      : history && notification?.draft_revision != null ? "终端里有未提交的输入，请先在原终端处理。"
      : history && notification?.waiting && !context ? "请先在原终端处理确认请求。" : "")}
    send={submitted => {
      if (!canSend || !panel.current()) return;
      let queued = false;
      void run(async () => {
        if (live && notification && history) queued = await queue.submit(submitted, delivery);
        else if (live && notification) await api.terminalSendMessage(terminalId, notification.identity_revision, submitted, delivery);
        else if (sendStopped) await sendStopped(submitted);
        else throw new Error("会话暂不可用");
        return emptyMessage;
      }).then(sent => {
        if (!sent) return;
        panel.sent();
        if (!queued) onSubmitted?.(submitted);
      }).finally(() => void refresh());
    }} />;
}
