import { DetailPanelFooter } from "../../components/DetailLayout";
import { DetailLoading, DetailSection } from "../../components/DetailSection";
import { useEffect, useRef, useState, type ClipboardEvent, type RefObject } from "react";
import { api } from "../../api";
import type { MailboxMessage, TerminalNotifications } from "../../types";
import { submitsOnEnter } from "../../components/common";
import Icon from "../../components/Icon";
import { useViewState } from "../../hooks/useViewState";
import { MailboxMessagePreview, useMailboxMessages } from "./MailboxMessages";
import type { Route } from "../../app/routes";

export default function TerminalMailbox({ terminalId, sessionId: session, notification, error: loadError, refresh, inputRef, navigate }: {
  terminalId: string; sessionId: string | null; notification: TerminalNotifications | null; error: string;
  refresh: () => Promise<void>;
  inputRef?: RefObject<HTMLTextAreaElement>;
  navigate: (route: Route) => void;
}) {
  const confirmedSession = notification?.session_id === session ? session : null;
  const { page, error: listError, refresh: refreshMessages, more } = useMailboxMessages(session, "unread");
  const [draft, setDraft] = useViewState(`mailbox.${session ?? terminalId}.draft`, "");
  const [editing, setEditing] = useState<{ message: MailboxMessage; text: string } | null>(null);
  const [deleting, setDeleting] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const pending = useRef(false);
  useEffect(() => {
    if (notification?.managed) { setEditing(null); setDeleting(null); }
    if (page && editing && !page.items.some(m => m.id === editing.message.id && m.revision === editing.message.revision)) setEditing(null);
    if (page && deleting && !page.items.some(m => m.id === deleting)) setDeleting(null);
  }, [notification?.managed, page, editing, deleting]);
  const run = async (fn: () => Promise<unknown>) => {
    if (pending.current) return;
    pending.current = true; setBusy(true); setError("");
    try { await fn(); }
    catch (e) { setError(String(e)); }
    finally { await Promise.all([refresh(), refreshMessages()]); pending.current = false; setBusy(false); }
  };
  const edit = (m: MailboxMessage, body: string | null) => run(async () => {
    if (!notification) return;
    await api.mailboxEdit(terminalId, notification.identity_revision, m.id, m.revision, body);
    setEditing(null); setDeleting(null);
  });
  const pasteImage = (event: ClipboardEvent<HTMLTextAreaElement>) => {
    const files = Array.from(event.clipboardData.files).filter(file => file.type.startsWith("image/"));
    if (!files.length) return;
    event.preventDefault();
    if (pending.current || !confirmedSession) return;
    const input = event.currentTarget, start = input.selectionStart, end = input.selectionEnd;
    void run(async () => {
      const paths: string[] = [];
      for (const file of files) {
        if (!["image/png", "image/jpeg", "image/webp"].includes(file.type) || file.size > 20 * 1024 * 1024) throw new Error("仅支持不超过 20 MiB 的 PNG、JPEG 和 WebP 图片");
        const data = await new Promise<string>((resolve, reject) => {
          const reader = new FileReader(); reader.onload = () => resolve(String(reader.result).split(",")[1]); reader.onerror = () => reject(new Error("读取图片失败")); reader.readAsDataURL(file);
        });
        paths.push(await api.terminalCacheImage(terminalId, { mime: file.type, data_base64: data }));
      }
      setDraft(current => `${current.slice(0, start)}${paths.join("\n")}${current.slice(end)}`);
    });
  };
  const managed = notification?.managed ?? false;
  const mutable = !!confirmedSession && !managed && !notification?.writing;
  return <DetailSection sectionId="mailbox" label="信箱" className="terminal-mailbox" title={<><Icon name="inbox" /><span>信箱{page ? `（${page.unread}）` : ""}</span></>} actions={<>
        <button className="btn ghost icon-button small" aria-label="提醒查信" title="提醒查信（立即插队）"
          disabled={!confirmedSession || !page?.unread || busy} onClick={() => void run(() => api.mailboxRemind(terminalId))}><Icon name="send" /></button>
      </>} status={<>
      {(error || loadError || listError || notification?.error) && <p role="alert" className="small warning">{error || loadError || listError || notification?.error}</p>}
    </>}>

    {!managed && confirmedSession && Boolean(page?.unread) && <p className="small muted">提醒会插队，请先清空草稿并退出终端菜单。</p>}
    {!session && notification && <p className="small muted">对话就绪后可以使用信箱。</p>}
    {((!session && !notification && !loadError) || (session && !page && !listError)) && <DetailLoading>正在读取信箱…</DetailLoading>}
    <div className="mailbox-unread-list" role="region" aria-label="未读来信列表" tabIndex={0}>
    {page?.items.map(m => <article className="mailbox-item" key={`${session}:${m.id}`} aria-label="未读来信">
      {editing?.message.id === m.id ? <div>
        <textarea aria-label="编辑来信" value={editing.text} onChange={e => setEditing({ ...editing, text: e.target.value })} disabled={busy} />
        <div className="mailbox-actions"><button className="btn small" disabled={busy || !editing.text.trim()} onClick={() => void edit(editing.message, editing.text)}>保存</button><button className="btn small ghost" onClick={() => setEditing(null)}>取消</button></div>
      </div> : <MailboxMessagePreview message={m} navigate={navigate} />}
      {mutable && <div className="mailbox-actions">
          <button className="btn ghost icon-button small" aria-label="编辑消息" disabled={busy} onClick={() => { setDeleting(null); setEditing({ message: m, text: m.body }); }}><Icon name="edit" /></button>
          {deleting === m.id ? <><button className="btn small danger" disabled={busy} onClick={() => void edit(m, null)}>确认永久删除</button><button className="btn small ghost" onClick={() => setDeleting(null)}>取消</button></>
            : <button className="btn ghost icon-button small" aria-label="删除消息" disabled={busy} onClick={() => { setEditing(null); setDeleting(m.id); }}><Icon name="trash" /></button>}
      </div>}
    </article>)}
    {page?.items.length === 0 && <p className="small muted">暂无未读来信</p>}
    {page?.next_cursor != null && <button className="btn small" onClick={() => void more()}>加载更多</button>}
    </div>
    <DetailPanelFooter><form className="mailbox-compose" onSubmit={e => { e.preventDefault(); if (!confirmedSession || !draft.trim()) return; const submitted = draft; void run(async () => { await api.mailboxSend(confirmedSession, submitted); setDraft(current => current === submitted ? "" : current); }); }}>
      <label htmlFor={`mailbox-input-${terminalId}`} className="small">写信</label>
      <textarea ref={inputRef} id={`mailbox-input-${terminalId}`} value={draft} disabled={!confirmedSession || busy} rows={4}
        onPaste={pasteImage} onChange={e => setDraft(e.target.value)} placeholder="输入文字或粘贴图片路径"
        aria-description="Enter 发送，Shift+Enter 换行"
        onKeyDown={e => {
          if (e.defaultPrevented || e.shiftKey || e.ctrlKey || e.altKey || e.metaKey || !submitsOnEnter(e)) return;
          e.preventDefault();
          if (!e.repeat) e.currentTarget.form?.requestSubmit();
        }} />
      <button className="btn small primary" type="submit" disabled={!confirmedSession || busy || !draft.trim()}
        title="Enter 发送，Shift+Enter 换行" aria-keyshortcuts="Enter">发信</button>
    </form></DetailPanelFooter>

  </DetailSection>;
}
