import { useEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { api } from "../../api";
import { useConversationPane } from "../../app/conversationPanes";
import type { Route } from "../../app/routes";
import CommandPalette from "../../components/CommandPalette";
import Icon from "../../components/Icon";
import Notice from "../../components/Notice";
import { Modal } from "../../components/common";
import type { MailboxMessage } from "../../types";
import { MailboxMessageDetail } from "./MailboxMessages";
import { WorkspaceMailProvider } from "./WorkspaceMail";
import { remoteOrigin } from "./mailboxOrigin";

type Props = { sessionId: string; navigate: (route: Route) => void };

export default function SessionSearchButton({ sessionId, navigate, origin, shortcut }: Props & { origin?: string; shortcut?: boolean }) {
  const { active } = useConversationPane();
  const button = useRef<HTMLButtonElement>(null);
  const [searchOpen, setSearchOpen] = useState(false);
  const [mailId, setMailId] = useState<string | null>(null);
  useEffect(() => {
    if (!active || !shortcut || searchOpen || mailId) return;
    const find = (event: KeyboardEvent) => {
      if (event.defaultPrevented || event.isComposing || event.keyCode === 229 || event.altKey || event.shiftKey ||
        !(event.ctrlKey || event.metaKey) || event.key.toLowerCase() !== "f") return;
      const trigger = button.current;
      if (!trigger || trigger.closest("[hidden]") || document.querySelector('.modal-backdrop:not([hidden] *), .popup-menu:not([hidden] *)')) return;
      event.preventDefault();
      trigger.click();
    };
    window.addEventListener("keydown", find);
    return () => window.removeEventListener("keydown", find);
  }, [active, shortcut, searchOpen, mailId]);
  // Stay inside the session surface when AppShell hides it to preserve the terminal.
  const portal = button.current?.closest(".session-content") ?? document.body;
  return <>
    <button ref={button} type="button" className="btn ghost icon-button" aria-label="搜索当前会话"
      title={shortcut ? "搜索当前会话 (⌘/Ctrl+F)" : "搜索当前会话"} aria-keyshortcuts={shortcut ? "Meta+f Control+f" : undefined}
      aria-haspopup="dialog" onClick={event => {
        event.currentTarget.focus();
        setSearchOpen(true);
      }}><Icon name="search" /></button>
    {searchOpen && createPortal(<CommandPalette onClose={() => setSearchOpen(false)} navigate={navigate}
      linkedSession={origin ? { origin, id: sessionId } : undefined}
      session={origin ? undefined : { id: sessionId, openMail: setMailId }} />, portal)}
    {mailId && createPortal(<MailboxSearchResult key={mailId} sessionId={sessionId} messageId={mailId}
      onClose={() => setMailId(null)} navigate={navigate} />, portal)}
  </>;
}

function MailboxSearchResult({ sessionId, messageId, onClose, navigate }: Props & { messageId: string; onClose: () => void }) {
  const [message, setMessage] = useState<MailboxMessage | null>(null);
  const [error, setError] = useState("");
  const [attempt, setAttempt] = useState(0);
  useEffect(() => {
    let active = true;
    void api.getSessionMailboxMessage(sessionId, messageId).then(item => {
      if (active) setMessage(item);
    }).catch(reason => {
      if (active) setError(String(reason));
    });
    return () => { active = false; };
  }, [sessionId, messageId, attempt]);
  return <Modal title="来信" onClose={onClose}>
    {message ? <WorkspaceMailProvider session={remoteOrigin(message) ? sessionId : null}>
      <MailboxMessageDetail message={message} navigate={route => { onClose(); navigate(route); }} />
    </WorkspaceMailProvider>
      : error ? <Notice role="alert">{error} <button type="button" className="btn small ghost" onClick={() => { setError(""); setAttempt(n => n + 1); }}>重试</button></Notice>
      : <p className="small muted" role="status">正在读取来信…</p>}
  </Modal>;
}
