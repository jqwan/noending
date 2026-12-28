import PopupMenu, { PopupMenuItem } from "../../components/PopupMenu";
import TerminalActivityIndicator from "./TerminalActivityIndicator";
import { useConversationPane } from "../../app/conversationPanes";
import { useTerminalActivitySeen } from "./useTerminalActivitySeen";
import { useEffect, useRef, useState } from "react";
import Icon from "../../components/Icon";
import type { Route, SessionEntry } from "../../app/routes";
import type { AgentTool } from "../../types";
import { capsOf } from "./sessionFormats";
import { openSessionTerminal, terminalContinueState, terminalForContinue } from "./continueDesktop";
import { useTerminalResumeStates } from "./useTerminalResumeStates";
import { rememberSessionPage, sessionTerminals, terminalDestination } from "./sessionNavigation";
import { useSessionTerminals } from "./useSessionTerminals";

function terminalCreatedLabel(value: string) {
  const created = new Date(value);
  if (!Number.isFinite(created.getTime())) return "创建时间未知";
  const now = new Date();
  const sameYear = created.getFullYear() === now.getFullYear();
  const today = sameYear && created.getMonth() === now.getMonth() && created.getDate() === now.getDate();
  const date = today ? "今天" : created.toLocaleDateString(undefined, {
    ...(sameYear ? {} : { year: "numeric" }), month: "numeric", day: "numeric",
  });
  return `${date} ${created.toLocaleTimeString(undefined, { hour: "2-digit", minute: "2-digit", second: "2-digit", hour12: false })}`;
}

/** One titlebar navigation group for history, detail and all bound terminals. */
export default function SessionSubpageTabs({ resumeRuntime, sessionId, entry, terminalId, terminalLive, title, agent, sourceKind, archived = false, terminalBusy = false, onTerminalBusyChange, navigate }: {
  sessionId: string | null;
  entry?: SessionEntry;
  resumeRuntime?: import("../../types").AgentRuntimeOverrides;
  terminalId?: string;
  terminalLive?: boolean;
  title?: string;
  agent?: AgentTool;
  sourceKind?: string;
  archived?: boolean;
  terminalBusy?: boolean;
  onTerminalBusyChange?: (busy: boolean) => void;
  navigate: (r: Route) => void;
}) {
  const { terminals, loading } = useSessionTerminals();
  const resumeStates = useTerminalResumeStates(sessionId ? [sessionId] : []);
  const peers = terminals.filter(t => sessionId ? t.session_id === sessionId : t.terminal_id === terminalId)
    .sort((a, b) => a.created_at.localeCompare(b.created_at) || a.terminal_id.localeCompare(b.terminal_id));
  const found = terminalId ? peers.find(t => t.terminal_id === terminalId)
    : sessionId ? terminalForContinue(sessionId, peers) : undefined;
  const selected = found && terminalId && terminalLive !== undefined ? { ...found, live: terminalLive } : found;
  const pane = useConversationPane();
  useTerminalActivitySeen(pane.active && terminalId && terminalLive !== undefined ? selected : undefined);
  const live = terminalId ? terminalLive ?? selected?.live : selected?.live;
  const [open, setOpen] = useState(false);
  const [launching, setLaunching] = useState(false);
  const root = useRef<HTMLDivElement>(null);
  const launchPending = useRef(false);
  const mounted = useRef(true);
  useEffect(() => { mounted.current = true; return () => { mounted.current = false; }; }, []);
  const canTerminal = !!terminalId || peers.length > 0 || !!agent && capsOf(agent, sourceKind).terminal;
  const actionPeers = terminalId ? [{ live: live === true }] : peers;
  const availability = terminalContinueState(sessionId, actionPeers, resumeStates[sessionId ?? ""], archived);

  // Keep the sidebar's remembered instance aligned with the terminal selector,
  // including when history/details choose a live peer after an instance exits.
  useEffect(() => {
    if (sessionId && selected) sessionTerminals.set(sessionId, selected.terminal_id);
  }, [sessionId, selected?.terminal_id]);

  useEffect(() => {
    setOpen(false);
    if (sessionId) rememberSessionPage(sessionId, terminalId
      ? { view: "terminal", terminalId, initialTitle: title, initialTool: agent, initialSessionId: sessionId }
      : { view: "session", sessionId, entry, initialTitle: title, initialTool: agent });
  }, [sessionId, terminalId, entry, title, agent]);
  useEffect(() => {
    if (!open) return;
    const pointer = (e: MouseEvent) => { if (!root.current?.contains(e.target as Node)) setOpen(false); };
    const key = (e: KeyboardEvent) => { if (e.key === "Escape") { setOpen(false); root.current?.querySelector<HTMLButtonElement>(".terminal-dropdown")?.focus(); } };
    document.addEventListener("mousedown", pointer);
    document.addEventListener("keydown", key);
    return () => { document.removeEventListener("mousedown", pointer); document.removeEventListener("keydown", key); };
  }, [open]);

  const openTerminal = async () => {
    if (launchPending.current || terminalBusy || loading) return;
    if (terminalId && live === true) return;
    if (!sessionId) {
      if (selected?.live) navigate(terminalDestination(selected));
      return;
    }
    if (!agent || availability.disabled) return;
    launchPending.current = true;
    setLaunching(true);
    onTerminalBusyChange?.(true);
    try { await openSessionTerminal({ id: sessionId, title, agent, archived_at: archived ? "archived" : null },
      route => { if (mounted.current) navigate(route); }, terminalId, "continue", resumeRuntime); }
    finally {
      launchPending.current = false;
      if (mounted.current) { setLaunching(false); onTerminalBusyChange?.(false); }
    }
  };
  const connecting = (launching && live !== true) || (!!terminalId && live === undefined);
  const terminalLabel = connecting ? "终端 · 正在连接" : terminalId || selected
    ? `终端 · ${live ? "已连接" : "已退出"}`
    : "在终端中继续";
  const terminalTitle = availability.disabled ? availability.title
    : connecting ? "正在连接终端" : live ? "切回终端" : availability.title;

  return <div className="session-navigation" ref={root} onKeyDown={e => {
    if (!open || !["ArrowDown", "ArrowUp", "Home", "End"].includes(e.key)) return;
    const items = [...(root.current?.querySelectorAll<HTMLButtonElement>('[role="menuitemradio"]') ?? [])];
    if (!items.length) return;
    e.preventDefault();
    const current = items.findIndex(item => item === document.activeElement);
    const next = e.key === "Home" ? 0 : e.key === "End" ? items.length - 1
      : (current + (e.key === "ArrowDown" ? 1 : current < 0 ? 0 : -1) + items.length) % items.length;
    items[next].focus();
  }}>
    <SessionPageButtons chat={!!sessionId && !archived && (peers.some(t => t.live) || !!agent && capsOf(agent, sourceKind).terminal && !!resumeStates[sessionId]?.available)}
      page={terminalId ? "terminal" : entry === "conversation" ? "conversation" : "detail"}
      disabled={!sessionId} onConversation={() => sessionId && navigate({ view: "session", sessionId, entry: "conversation", initialTitle: title, initialTool: agent })}
      onDetail={() => sessionId && navigate({ view: "session", sessionId, initialTitle: title, initialTool: agent })}
      terminal={canTerminal ? {
        label: terminalLabel, title: terminalTitle, connecting, live,
        disabled: launching || terminalBusy || connecting || loading || availability.disabled,
        open: () => void openTerminal(),
      } : undefined}>
        {peers.length > 1 && <button className="terminal-dropdown" aria-label="切换终端" title="切换终端"
          aria-expanded={open} aria-haspopup="menu" onClick={() => setOpen(value => !value)}><Icon name="chevronDown" /></button>}
    </SessionPageButtons>
    {open && <PopupMenu className="continue-split-menu terminal-menu" role="menu" aria-label="会话终端" onDismiss={() => setOpen(false)}>
      {peers.map(t => <PopupMenuItem selected={t.terminal_id === (terminalId ?? selected?.terminal_id)} key={t.terminal_id} className="continue-menu-item" role="menuitemradio"
        aria-checked={t.terminal_id === (terminalId ?? selected?.terminal_id)}
        onClick={() => { setOpen(false); navigate({ ...terminalDestination(t), initialTitle: title ?? t.session_title ?? undefined }); }}>
        <span className={`terminal-menu-icon ${t.live ? "terminal-running" : "terminal-exited"}`}><Icon name="terminal" /></span>
        <span className="menu-label">{terminalCreatedLabel(t.created_at)}</span>
        <TerminalActivityIndicator terminal={t} />

      </PopupMenuItem>)}
    </PopupMenu>}
  </div>;
}

/** A remote session supplies its own actions and never consults the local PTY registry. */
export function SessionPageButtons({ page, chat, disabled, onConversation, onDetail, terminal, children }: {
  chat?: boolean;
  page: "conversation" | "detail" | "terminal";
  disabled?: boolean;
  onConversation: () => void;
  onDetail: () => void;
  terminal?: { label: string; title: string; connecting: boolean; live?: boolean; disabled: boolean; open: () => void };
  children?: React.ReactNode;
}) {
  return <div className="settings-seg icon-seg" role="group" aria-label="会话子页">
    <button className={page === "conversation" ? "on" : ""} aria-pressed={page === "conversation"}
      aria-label={chat ? "聊天" : "历史消息"} title={chat ? "聊天" : "历史消息"} disabled={disabled} onClick={onConversation}><Icon name="chatLines" /></button>
    <button className={page === "detail" ? "on" : ""} aria-pressed={page === "detail"}
      aria-label="会话详情" title="会话详情" disabled={disabled} onClick={onDetail}><Icon name="info" /></button>
    {terminal && <button className={`${page === "terminal" ? "on " : ""}${terminal.connecting ? "terminal-connecting" : terminal.live === true ? "terminal-running" : terminal.live === false ? "terminal-exited" : ""}`}
      aria-pressed={page === "terminal"} aria-label={terminal.label} title={terminal.title}
      aria-busy={terminal.connecting} disabled={terminal.disabled} onClick={terminal.open}>
      <Icon name={terminal.connecting ? "refresh" : "terminal"} /></button>}
    {children}
  </div>;
}
