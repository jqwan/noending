import { PopupMenuItem } from "../../components/PopupMenu";
import { DetailLayout, DetailPanelProvider } from "../../components/DetailLayout";
import { SplitButton, useConversationPane } from "../../app/conversationPanes";
import { invalidateTargets } from "../../app/removedTargets";
import { useCallback, useEffect, useRef, useState } from "react";
import { Terminal } from "@xterm/xterm";
import { FitAddon } from "@xterm/addon-fit";
import { listen } from "@tauri-apps/api/event";
import "@xterm/xterm/css/xterm.css";
import "./sessions.css";
import PageHeader from "../../layout/PageHeader";
import SessionCollaboration from "./SessionCollaboration";
import SessionSubpageTabs from "./SessionSubpageTabs";
import { TerminalMessageComposer } from "./TerminalMailbox";
import { useMailbox, isTerminalReply } from "./useMailbox";
import { DesktopContinueButton, SessionActionMenu } from "./SessionHeaderActions";
import SessionSearchButton from "./SessionSearchButton";
import TerminalManagementControl from "./TerminalManagementControl";
import { openSessionTerminal, useToolStatus } from "./continueDesktop";
import { preferredTerminal, terminalDestination } from "./sessionNavigation";
import { copyToClipboard, Modal } from "../../components/common";
import { SESSION_RENAMED } from "./SessionRename";
import DialogActions from "../../components/DialogActions";
import AgentToolIcon from "../../components/AgentToolIcon";
import Icon from "../../components/Icon";
import { api } from "../../api";
import { showToast } from "../../components/Toast";
import { sessionDisplayTitle } from "./SessionTable";
import type { AgentTool, TerminalBound, TerminalSnapshot } from "../../types";
import { type Route } from "../../app/routes";
import { liveTerminals, disposeTerminal, applyNotificationInputOwnership } from "./terminalCache";
import { observeTerminalTheme } from "./terminalTheme";
import { connectTerminalInput, isTerminalWheel } from "./terminalInput";
import { connectWindowsClipboard, isWindowsTerminal } from "./terminalWindows";
import { canFocusTerminal, connectTerminalLayout } from "./terminalLayout";
import { connectTerminalViewport } from "./terminalViewport";
import { createTerminalOutput } from "./terminalOutput";
import { Unicode11Addon } from "@xterm/addon-unicode11";
import { connectTerminalKeyboard, isMacTerminal } from "./terminalKeyboard";
import { terminalOptions, createTerminalRenderer, attachTerminalLayout } from "./terminalPresentation";
import { connectTerminalLinks } from "./terminalLinks";
import { connectTerminalFileLinks } from "./terminalFileLinks";
import { nextSessionFileRequest, sessionFilesProjectId, useSessionFiles } from "./useSessionFiles";
import { subscribeTerminalStream, type TerminalStream } from "./terminalStream";
import { sessionDetailCache } from "./sessionDetailCache";

/**
 * 会话页的内嵌终端面板。路由保留 terminal_id 以访问尚未绑定的实例；PTY 与 scrollback 都归后端（terminal
 * registry），本组件只是 attach/detach 客户端——切走再切回（remount）进程
 * 照跑，xterm 实例按 terminal_id 常驻，重挂零重建。
 *
 * 当前会话身份由后端从 AgentTool 的原生会话 ID 确认。CLI 内切换会话时，
 * `terminal-bound` 推送新版身份（尚未摄入时为 null），视图随之更新标题与
 * 详情入口。身份版本阻止迟到快照或详情请求把界面退回旧会话。
 *
 * 后台运行时关窗只释放视图。完全退出后端才会结束内嵌终端。
 */

type TerminalState =
  | { kind: "loading" }
  | { kind: "error"; message: string }
  | { kind: "ready"; snapshot: TerminalSnapshot; exited: boolean; stream: TerminalStream | null };

/** 注册表的身份广播：绑定、切换与 pending 清空都走同一个版本化通道。 */
const EVENT_BOUND = "terminal-bound";

type BoundIdentity = {
  cwd: string | null;
  revision: number;
  sessionId: string | null;
  title: string | null;
};

/** 测试钩子：模块级注册表会跨用例存活。 */
export function resetLiveTerminalsForTests(): void {
  for (const id of liveTerminals.keys()) disposeTerminal(id);
}

export default function SessionTerminalView({ terminalId, initialTitle, initialTool, initialSessionId, navigate }: {
  /** 独立终端路由：内嵌新建与「先跳后启」的共同落点。 */
  terminalId: string;
  /** 会话页跳转带来的首帧占位；随后由版本化后端身份替换。 */
  initialTitle?: string;
  initialTool?: AgentTool;
  initialSessionId?: string;
  navigate: (r: Route) => void;
}) {
  const pane = useConversationPane();
  const cachedTerminal = liveTerminals.get(terminalId);
  const [state, setState] = useState<TerminalState>(() => cachedTerminal
    ? { kind: "ready", snapshot: cachedTerminal.snapshot, exited: cachedTerminal.exited, stream: null }
    : { kind: "loading" });
  const containerRef = useRef<HTMLDivElement | null>(null);
  const messageInputRef = useRef<HTMLTextAreaElement>(null);
  const inputOwnership = useRef<{ terminalId: string; managed: boolean } | null>(null);
  const focusMessageInput = useCallback(() => {
    const input = messageInputRef.current;
    if (input && canFocusTerminal(input)) input.focus();
  }, []);
  // 路由种子只填首帧；任何权威快照/事件（包括 null）都会替换它。
  const [identity, setIdentity] = useState<BoundIdentity>({
    cwd: cachedTerminal?.snapshot.cwd ?? null,
    revision: cachedTerminal?.snapshot.identity_revision ?? -1,
    sessionId: cachedTerminal ? cachedTerminal.snapshot.session_id : initialSessionId ?? null,
    title: cachedTerminal ? cachedTerminal.snapshot.session_title : initialTitle ?? null,
  });
  const identityRef = useRef(identity);
  const boundSessionId = identity.sessionId;
  const boundTitle = identity.title;
  const [connectionAttempt, setConnectionAttempt] = useState(0);
  const [terminalBusy, setTerminalBusy] = useState(false);
  const [operation, setOperation] = useState<"close" | "restart" | "continue" | null>(null);
  const [restartConfirmation, setRestartConfirmation] = useState<number | null>(null);
  const { notification, error: mailboxError, apply: applyNotification, refresh: refreshMailbox } = useMailbox(terminalId);
  // Show the known mailbox while its permissions are refreshed. An older
  // notification response must not re-enable actions after a terminal rebind.
  const mailboxNotification = notification && (notification.identity_revision > identity.revision ||
    (notification.identity_revision === identity.revision && notification.session_id === boundSessionId))
    ? notification : null;
  const mailboxSessionId = mailboxNotification ? mailboxNotification.session_id : boundSessionId;
  const operationPending = useRef(false);
  const [metaRefresh, setMetaRefresh] = useState(0);
  useEffect(() => {
    const renamed = (event: Event) => {
      const { id, title } = (event as CustomEvent<{ id: string; title: string | null }>).detail;
      if (id !== boundSessionId) return;
      if (title === null) { setMetaRefresh(n => n + 1); return; }
      setSessionMeta(meta => meta?.id === id ? { ...meta, title, customTitle: title } : meta);
      const current = identityRef.current;
      if (current.sessionId !== id) return;
      const next = { ...current, title };
      identityRef.current = next;
      setIdentity(next);
      const cached = liveTerminals.get(terminalId);
      if (cached) cached.snapshot = { ...cached.snapshot, session_title: title };
    };
    window.addEventListener(SESSION_RENAMED, renamed);
    return () => window.removeEventListener(SESSION_RENAMED, renamed);
  }, [boundSessionId, terminalId]);
  const [sessionMeta, setSessionMeta] = useState<{ id: string; projectId: string | null; sourceKind: string; archived: boolean; title?: string | null; customTitle?: string | null } | null>(() => {
    const id = cachedTerminal?.snapshot.session_id ?? initialSessionId;
    const detail = id ? sessionDetailCache.get(id) : undefined;
    return detail && id ? { id, projectId: sessionFilesProjectId(detail), sourceKind: detail.session.source_kind, archived: !!detail.session.archived_at, title: detail.session.title, customTitle: detail.custom_title } : null;
  });
  const mountedRef = useRef(true);
  useEffect(() => { mountedRef.current = true; return () => { mountedRef.current = false; }; }, []);

  const applyIdentity = useCallback((update: TerminalBound & { session_title?: string | null }, fromSnapshot = false) => {
    const current = identityRef.current;
    if (update.identity_revision < current.revision) return;
    // 同版本广播是重复通知；同版本快照可补齐权威标题，但不能改变身份。
    if (update.identity_revision === current.revision && (!fromSnapshot || update.session_id !== current.sessionId)) return;
    let title: string | null = null;
    if (update.session_id) {
      if (update.session_title != null) title = sessionDisplayTitle(update.session_title);
      else if (update.session_id === current.sessionId) title = current.title;
    }
    const next = { revision: update.identity_revision, sessionId: update.session_id, title,
      cwd: update.cwd === undefined && update.session_id === current.sessionId ? current.cwd : update.cwd ?? null };
    const live = liveTerminals.get(terminalId);
    if (live) live.snapshot = { ...live.snapshot, identity_revision: next.revision, session_id: next.sessionId, session_title: next.title, cwd: next.cwd };
    identityRef.current = next;
    setIdentity(next);
  }, [terminalId]);

  const closeTerminal = async () => {
    if (operationPending.current || terminalBusy) return;
    operationPending.current = true;
    setOperation("close");
    try {
      const closed = await api.terminalClose(terminalId);
      let remaining: import("../../types").TerminalSummary[] = [];
      try { remaining = await api.terminalList(); } catch { /* Closing succeeded; still leave the removed terminal. */ }
      const peers = remaining.filter(t => t.terminal_id !== terminalId && t.session_id === closed.session_id && !!closed.session_id);
      const next = closed.session_id ? preferredTerminal(closed.session_id, peers.filter(t => t.live)) ?? peers[0] : undefined;
      const destination: Route = next ? terminalDestination(next)
        : closed.session_id ? { view: "session", sessionId: closed.session_id, ...(closed.session_id === boundSessionId ? { initialTitle: boundTitle ?? undefined, initialTool: snapshot?.agent ?? initialTool } : {}) }
        : { view: "new-session" };
      if (mountedRef.current) navigate(destination);
      invalidateTargets({ terminalIds: [terminalId], replacement: destination });
    } catch (e) { if (mountedRef.current) showToast(`关闭失败：${String(e)}`); }
    finally { operationPending.current = false; if (mountedRef.current) setOperation(null); }
  };

  // 连接失败时重试挂载原终端。
  const bootstrap = () => setConnectionAttempt((attempt) => attempt + 1);

  // 身份、输出与退出都先完成订阅，再读快照。输出按字节位置去掉快照重叠。
  useEffect(() => {
    let active = true;
    let unlisten: (() => void) | undefined;
    if (!liveTerminals.has(terminalId)) setState({ kind: "loading" });
    const identityReady = listen<TerminalBound>(EVENT_BOUND, (e) => {
      if (active && e.payload.terminal_id === terminalId) applyIdentity(e.payload);
    }).then(stop => {
      if (!active) stop();
      else unlisten = stop;
    });
    // 缓存实例已经持有常驻输出订阅，重挂时不能再订阅或重放。
    const cached = liveTerminals.get(terminalId);
    const stream = cached ? null : subscribeTerminalStream(terminalId,
      isWindowsTerminal() ? {
        acknowledge: (offset, consumerId) => api.terminalAcknowledgeOutput(terminalId, offset, consumerId),
        release: consumerId => api.terminalReleaseOutput(terminalId, consumerId),
      } : undefined);
    void Promise.all([identityReady, stream?.ready])
      .then(async () => {
        if (!active) return;
        const snapshot = await (stream
          ? stream.attach(consumerId => consumerId ? api.terminalAttach(terminalId, consumerId) : api.terminalAttach(terminalId))
          : api.terminalAttach(terminalId));
        if (!active) return;
        applyIdentity(snapshot, true);
        setState({ kind: "ready", snapshot, stream, exited: !snapshot.live || !!cached?.exited || !!stream?.exited });
      })
      .catch((error) => {
        stream?.dispose();
        if (active) {
          if (cached) showToast(`无法刷新终端状态：${String(error)}`);
          else setState({ kind: "error", message: String(error) });
        }
      });
    return () => {
      active = false;
      unlisten?.();
      if (!stream?.retained) stream?.dispose();
    };
  }, [terminalId, connectionAttempt, applyIdentity]);

  // 读取当前会话的格式、归档状态和标题；版本检查防住 A→B→A 的迟到请求。
  useEffect(() => {
    if (!identity.sessionId || identity.revision < 0) return;
    const { sessionId, revision } = identity;
    let live = true;
    api.getSessionDetail(sessionId)
      .then((d) => {
        const current = identityRef.current;
        if (!live || current.revision !== revision || current.sessionId !== sessionId) return;
        setSessionMeta({ id: sessionId, projectId: sessionFilesProjectId(d), sourceKind: d.session.source_kind, archived: !!d.session.archived_at, title: d.session.title, customTitle: d.custom_title });
        if (current.title !== null && !metaRefresh) return;
        const next = { ...current, title: sessionDisplayTitle(d.session.title) };
        const cached = liveTerminals.get(terminalId);
        if (cached) cached.snapshot = { ...cached.snapshot, session_title: next.title };
        identityRef.current = next;
        setIdentity(next);
      })
      .catch(() => {});
    return () => {
      live = false;
    };
  }, [identity.sessionId, identity.revision, terminalId, metaRefresh]);

  // xterm 生命周期：实例按 terminal_id 常驻（liveTerminals），本 effect 只做
  // 两件事——首次创建（open + 监听 + 回放一次 scrollback），或重挂（把存活的
  // DOM 节点搬回新容器）。unmount 只断开 ResizeObserver 和横幅联动，不销毁
  // 实例；PTY 输出在 detach 期间继续写入同一实例。
  const snapshot = state.kind === "ready" ? state.snapshot : null;
  const stream = state.kind === "ready" ? state.stream : null;
  const exited = state.kind === "ready" && state.exited;
  useEffect(() => {
    if (snapshot === null || containerRef.current === null) return;
    const id = snapshot.terminal_id;
    const container = containerRef.current;

    let entry = liveTerminals.get(id);
    if (!entry) {
      if (!stream) return;
      const windows = isWindowsTerminal();
      const term = new Terminal({ ...terminalOptions(isMacTerminal()), ...(windows ? {
        cols: snapshot.cols, rows: snapshot.rows,
        fontFamily: "Consolas, 'Courier New', monospace", fontSize: 14,
        cursorBlink: false, minimumContrastRatio: 1, allowProposedApi: true,
      } : {}) });
      // ConPTY startup is handled by the host. Answering old OSC/CSI probes
      // on first view can send Esc and a color report into a running prompt.
      const replayingHistory = () => windows && stream.replaying;
      const stopTheme = observeTerminalTheme(term, (data) => {
        if (replayingHistory() || !snapshot.live || liveTerminals.get(id)?.exited) return;
        void api.terminalInput(id, data, false, liveTerminals.get(id)?.inputRevision ?? 0).catch(() => {});
      }, windows);
      const fit = new FitAddon();
      term.loadAddon(fit);
      term.open(container);
      const guardFocus = () => {
        const live = liveTerminals.get(id);
        if (!live || !live.managed && !live.exited) return;
        term.blur();
        if (live.managed) live.onManagedFocus?.();
      };
      term.textarea?.addEventListener("focus", guardFocus);
      let stopViewport = () => {};
      let output: ReturnType<typeof createTerminalOutput> | undefined;
      const renderer = createTerminalRenderer(term);
      if (windows) {
        term.loadAddon(new Unicode11Addon());
        term.unicode.activeVersion = "11";
        stopViewport = connectTerminalViewport(term);
        output = createTerminalOutput(term);
      }
      term.textarea?.setAttribute("aria-label", "终端输入");
      term.textarea?.setAttribute("aria-description", "F6 返回页面操作");
      const stopLinks = connectTerminalLinks(term, isMacTerminal(), api.openRemoteUrl);
      const stopKeyboard = windows ? connectWindowsClipboard(term, {
        read: api.readClipboardForTerminal, copy: api.writeClipboardForTerminal,
        live: () => !liveTerminals.get(id)?.exited && !liveTerminals.get(id)?.managed && !!liveTerminals.get(id)?.inputReady,
      }) : connectTerminalKeyboard(term, {
        mac: isMacTerminal(),
        writable: () => !liveTerminals.get(id)?.exited && !liveTerminals.get(id)?.managed && !!liveTerminals.get(id)?.inputReady,
        readClipboard: api.readClipboardForTerminal,
        copy: copyToClipboard,
      });

      // 输入通道随实例常驻：detach 期间没有 UI 焦点自然无输入，无需重建。
      const stopInput = connectTerminalInput(term, (data, binary) => {
        const liveNow = liveTerminals.get(id);
        if (!liveNow || liveNow.exited) return;
        if (isTerminalReply(data)) {
          if (replayingHistory()) return;
        } else {
          if (!liveNow.inputReady) return;
          if (liveNow.managed && (term.modes.mouseTrackingMode === "none" || !isTerminalWheel(data, binary))) return;
        }
        api.terminalInput(id, data, binary, liveNow.inputRevision ?? 0).catch(() => {
          // 已退出的终端拒绝输入：横幅已说明，不再打扰。
        });
      });

      entry = {
        snapshot: { ...snapshot, session_id: identityRef.current.sessionId, identity_revision: identityRef.current.revision,
          session_title: identityRef.current.title, cwd: identityRef.current.cwd },
        term,
        fit,
        renderer,
        dimensions: { cols: snapshot.cols, rows: snapshot.rows },
        unlisteners: [stopTheme, stopInput, stopKeyboard, stopLinks, stopViewport, () => term.textarea?.removeEventListener("focus", guardFocus), () => output?.dispose(), () => renderer.dispose(), () => stream.dispose()],
        exited: !snapshot.live || stream.exited,
        onExit: null,
      };
      liveTerminals.set(id, entry);
      stream.replay(snapshot, (data, done) => output ? output.write(data, done) : term.write(data, done), () => {
        const live = liveTerminals.get(id);
        if (live) {
          live.exited = true;
          live.onExit?.();
        }
      });
    } else {
      entry.snapshot = { ...snapshot, identity_revision: identityRef.current.revision,
        session_id: identityRef.current.sessionId, session_title: identityRef.current.title, cwd: identityRef.current.cwd };
      entry.exited ||= !snapshot.live;
      // 重挂：搬回节点，不回放、不新建。状态（含 detach 期间的输出与退出
      // 事实）都在实例里。
      if (entry.term.element) container.appendChild(entry.term.element);
    }
    const live = entry;
    live.onManagedFocus = focusMessageInput;

    // 横幅与实例的退出事实同步：挂载时读一次，之后由 exit 事件推送。
    setState((prev) =>
      prev.kind === "ready" && prev.snapshot.terminal_id === id
        ? { ...prev, exited: live.exited }
        : prev,
    );
    live.onExit = () => {
      setState((prev) =>
        prev.kind === "ready" && prev.snapshot.terminal_id === id
          ? { ...prev, exited: true }
          : prev,
      );
    };

    if (isWindowsTerminal()) {
      const layout = connectTerminalLayout(live.term, live.fit, container,
        (cols, rows) => live.exited ? Promise.resolve() : api.terminalResize(id, cols, rows), snapshot);
      return () => { live.onExit = null; live.onManagedFocus = null; live.term.element?.dispatchEvent(new Event("terminal-view-detached")); layout.dispose(); };
    }

    const layout = attachTerminalLayout(live.term, live.fit, container, (cols, rows) => {
      if (live.exited || (cols === live.dimensions.cols && rows === live.dimensions.rows)) return;
      const previous = live.dimensions;
      const next = { cols, rows };
      live.dimensions = next;
      void api.terminalResize(id, cols, rows).catch(() => {
        if (live.dimensions === next) live.dimensions = previous;
      });
    });
    live.renderer.onDimensionsChange = layout.refresh;
    layout.refresh();

    return () => {
      live.onExit = null;
      live.onManagedFocus = null;
      live.renderer.onDimensionsChange = null;
      layout.dispose();
    };
  }, [snapshot, stream, focusMessageInput]);

  useEffect(() => {
    const live = liveTerminals.get(terminalId);
    if (!notification || !live) return;
    applyNotificationInputOwnership(terminalId, notification);
    if (live.exited) live.term.blur();
    const previous = inputOwnership.current;
    const managed = live.managed === true;
    if (!previous || previous.terminalId !== terminalId || previous.managed !== managed) {
      inputOwnership.current = { terminalId, managed };
      // The takeover dialog restores its previous focus when it closes. Apply
      // the new input owner's focus after that cleanup, without moving the TUI cursor.
      requestAnimationFrame(() => {
        if (!mountedRef.current || liveTerminals.get(terminalId) !== live || live.managed !== managed) return;
        if (managed) {
          live.term.blur();
          focusMessageInput();
        } else if (previous?.terminalId === terminalId && previous.managed && !live.exited) {
          if (containerRef.current && canFocusTerminal(containerRef.current)) live.term.focus();
        }
      });
    }
  }, [notification, snapshot, exited, terminalId, focusMessageInput]);

  // 未绑定的终端以「新会话」为名；绑定后标题换成会话本名。agent 在
  // attach 回来前用路由种子，避免首帧丢失图标。
  const headerTitle = boundTitle ?? (boundSessionId ? "" : "新会话");
  const headerAgent = snapshot?.agent ?? initialTool ?? null;
  const toolStatus = useToolStatus(Boolean(boundSessionId && headerAgent));
  const meta = sessionMeta?.id === boundSessionId ? sessionMeta : null;
  const fileContext = useSessionFiles(identity.revision >= 0 ? boundSessionId : null, meta?.projectId ?? null, identity.cwd);
  const [fileRequest, setFileRequest] = useState<{ sequence: number; text: string; cwd: string | null; revision: number; projectId: string } | null>(null);
  // A cached xterm outlives its React view. Register file gestures for only the
  // mounted view's current, bound project; web links belong to the terminal itself.
  useEffect(() => {
    const term = liveTerminals.get(terminalId)?.term;
    if (!snapshot || !term || !fileContext) return;
    const revision = identity.revision;
    return connectTerminalFileLinks(term, isMacTerminal(), text => {
      if (identityRef.current.revision !== revision) return;
      setFileRequest({ sequence: nextSessionFileRequest(), text, cwd: identityRef.current.cwd,
        revision, projectId: fileContext.project.project.id });
    });
  }, [terminalId, snapshot, fileContext, identity.revision]);
  const busy = operation !== null || terminalBusy;
  const recoveryUnavailable = state.kind !== "ready" ? "终端未连接"
    : !boundSessionId || identity.revision < 0 ? "终端尚未绑定会话"
    : meta?.archived ? "已归档的会话不能继续，请先取消归档" : null;
  const recoveryLabel = operation === "restart" ? "正在重启 运行工具" : operation === "continue" ? "正在继续会话"
    : exited ? "继续会话" : "重启 运行工具";
  const recoverTerminal = async (mode: "restart" | "continue") => {
    if (operationPending.current || terminalBusy || recoveryUnavailable || !boundSessionId || !headerAgent) return;
    if (mode === "restart" && restartConfirmation !== identityRef.current.revision) return;
    if (identityRef.current.sessionId !== boundSessionId) return;
    operationPending.current = true;
    setRestartConfirmation(null);
    setOperation(mode);
    try {
      await openSessionTerminal({ id: boundSessionId, title: boundTitle, agent: headerAgent },
        route => { if (mountedRef.current) navigate(route); },
        mode === "restart" ? terminalId : undefined, mode);
    } finally {
      operationPending.current = false;
      if (mountedRef.current) setOperation(null);
    }
  };

  return (
    <DetailPanelProvider kind="terminal" forceDrawer={pane.split} fileContext={fileContext}
      connectingSessionId={state.kind === "loading" ? initialSessionId : undefined}
      fileRequest={fileRequest?.revision === identity.revision && fileRequest.projectId === fileContext?.project.project.id ? fileRequest : null}
      hint={snapshot?.live && !exited && mailboxNotification?.managed
        ? boundSessionId ? "终端已自动托管，可在下方发送消息或点击「接管终端」恢复输入"
          : "等待会话绑定。需要登录或手动发送首条消息时，请点击「接管终端」。"
        : undefined}><div className="main fill detail-page">
      <PageHeader
        title={headerTitle} icon={headerAgent ? <AgentToolIcon agent={headerAgent} size={18} /> : <Icon name="terminal" />}
        navigation={<SessionSubpageTabs sessionId={boundSessionId} title={headerTitle} terminalId={terminalId} terminalLive={state.kind === "ready" ? !exited : undefined}
              agent={headerAgent ?? undefined} sourceKind={meta?.sourceKind} archived={meta?.archived}
              terminalBusy={operation !== null} onTerminalBusyChange={setTerminalBusy} navigate={navigate} />}
        actions={
          <>
            <SplitButton />
            {boundSessionId && <SessionSearchButton key={boundSessionId} sessionId={boundSessionId} navigate={navigate} />}
            {mailboxNotification && (boundSessionId || mailboxNotification.managed) && (
              <TerminalManagementControl key={`${terminalId}:${mailboxNotification.identity_revision}`}
                notification={mailboxNotification} apply={applyNotification}
                disabled={busy || state.kind !== "ready" || exited || mailboxNotification.identity_revision !== identity.revision} />
            )}
            {exited && <button type="button" className="btn ghost icon-button" aria-label={recoveryLabel} title={recoveryUnavailable ?? recoveryLabel}
              aria-busy={operation === "continue"} disabled={busy || !!recoveryUnavailable} onClick={() => void recoverTerminal("continue")}>
              <Icon name={operation === null ? "play" : "refresh"} />
            </button>}
            <SessionActionMenu busy={busy || state.kind !== "ready"} session={boundSessionId && headerAgent && meta ? {
              sessionId: boundSessionId, agent: headerAgent, sourceKind: meta.sourceKind, archived: meta.archived,
              title: meta.title ?? undefined, customTitle: meta.customTitle,
              projectId: meta.projectId, navigate, live: !exited,
            } : undefined}>
              {boundSessionId && headerAgent && <DesktopContinueButton menu toolStatus={toolStatus} sessionId={boundSessionId} agent={headerAgent}
                sourceKind={meta?.sourceKind} archived={meta?.archived ?? false} />}
              {!exited && <PopupMenuItem role="menuitem" title={recoveryUnavailable ?? recoveryLabel}
                aria-busy={operation === "restart"} disabled={busy || !!recoveryUnavailable} onClick={() => setRestartConfirmation(identity.revision)}>
                <Icon name="refresh" />{recoveryLabel}
              </PopupMenuItem>}
              <PopupMenuItem role="menuitem" disabled={busy || state.kind === "loading"} onClick={() => void closeTerminal()}>
                <Icon name="close" />{exited ? "移除终端" : "关闭终端"}
              </PopupMenuItem>
            </SessionActionMenu>
          </>
        }
      />

      {restartConfirmation === identity.revision && !recoveryUnavailable && (
        <Modal title="重启 运行工具" onClose={() => setRestartConfirmation(null)}>
          <p>将停止此会话的所有终端，再重新启动 运行工具 继续原会话。正在执行的操作会中断，终端里未发送的草稿可能丢失。</p>
          <DialogActions>
            <button type="button" className="btn" onClick={() => setRestartConfirmation(null)}>取消</button>
            <button type="button" className="btn danger" disabled={busy} onClick={() => void recoverTerminal("restart")}>重启 运行工具</button>
          </DialogActions>
        </Modal>
      )}

      {state.kind === "loading" && <DetailLayout label="终端详情栏" panel={<div className="empty">正在确认会话…</div>}>
        <div className="empty">正在连接内嵌终端…</div>
      </DetailLayout>}
      {state.kind === "error" && (
        <div className="empty">
          内嵌终端不可用。
          <div className="small" style={{ marginTop: 4 }}>{state.message}</div>
          <div style={{ marginTop: 12 }}>
            <button className="btn small" onClick={bootstrap}>重试</button>
          </div>
        </div>
      )}
      {snapshot !== null && (
        <>
          {snapshot.live && !boundSessionId && (
            <div className="terminal-exit-banner" role="status">
              AgentTool 运行中。绑定会话后可查看详情。
            </div>
          )}
          {exited && (
            <div className="terminal-exit-banner" role="status">
              AgentTool 已退出
              {snapshot.exit_code !== null && <>（退出码 {snapshot.exit_code}）</>}。
            </div>
          )}
          <DetailLayout mainClassName="detail-main-terminal" label="终端详情栏" panel={
            <SessionCollaboration terminalId={terminalId} sessionId={mailboxSessionId} boundSessionId={boundSessionId}
              notification={mailboxNotification} error={mailboxError} refresh={refreshMailbox}
              navigate={navigate} readOnly={meta?.archived} schedules={identity.revision >= 0} />
          }>
            <div className={`terminal-host${isMacTerminal() ? " terminal-mac" : ""}`} data-platform={isWindowsTerminal() ? "windows" : isMacTerminal() ? "mac" : "other"} ref={containerRef} />
            <TerminalMessageComposer key={mailboxSessionId ?? terminalId} terminalId={terminalId} sessionId={mailboxSessionId}
              notification={mailboxNotification} refresh={refreshMailbox} inputRef={messageInputRef} live={!exited && snapshot.live} />
          </DetailLayout>
        </>
      )}

    </div></DetailPanelProvider>
  );
}
