import WorkspaceAccess from "../features/workspaces/WorkspaceAccess";
import WorkspaceHub from "../features/workspaces/WorkspaceHub";
import { desktopProvider } from "../features/workspaces/desktop";
import { useCallback, useEffect, useLayoutEffect, useRef, useState, useTransition, type CSSProperties } from "react";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { api } from "../api";
import Sidebar from "../layout/Sidebar";
import NavigationRail, { isSessionRoute } from "../layout/NavigationRail";
import WindowsWindowControls from "../layout/WindowsWindowControls";
import { ConversationDesk, ConversationPages } from "./ConversationDesk";
import Router from "./Router";
import { rememberSessionPage } from "../features/sessions/sessionNavigation";
import CommandPalette from "../components/CommandPalette";
import ErrorBoundary from "../components/ErrorBoundary";
import { prepareNavigation } from "./navigation";
import { clearReadResources } from "../hooks/readResource";
import { useAutoHideScrollbars } from "../hooks/useAutoHideScrollbars";
import { useLoadingDelay } from "../hooks/useLoadingDelay";
import ToastHost, { showToast } from "../components/Toast";
import Icon from "../components/Icon";
import PanelToggle from "../components/PanelToggle";
import PanelResizer from "../components/PanelResizer";
import { LaunchDetailsHost } from "../features/launcher/LaunchResultModal";
import { EVT_SYNCED, EVT_TERMINALS, EVT_TERMINAL_ACTIVITY, withoutAction, type Route } from "./routes";
import { EVT_REMOVED, isRemovedRoute, type RemovedTargets } from "./removedTargets";
import { sessionDetailCache } from "../features/sessions/sessionDetailCache";
import { clearSessionsCache } from "../features/sessions/sessionsCache";
import { clearProjectDetailCache } from "../features/projects/projectDetailCache";
import { clearProjectCardsCache } from "../features/projects/projectCardsCache";
import { clearWorkstreamCardsCache } from "../features/workstreams/useWorkstreamCards";



type NavigationState = { entries: Route[]; index: number };

function sameRoute(a: Route, b: Route): boolean {
  const left = withoutAction(a);
  const right = withoutAction(b);
  if (left.view === "linked" && right.view === "linked") return left.origin === right.origin
    && left.target.kind === right.target.kind && left.target.id === right.target.id
    && left.target.entry === right.target.entry && left.target.messageAnchor?.id === right.target.messageAnchor?.id;
  if (left.view === "sessions" && right.view === "sessions") {
    return (left.scope ?? "active") === (right.scope ?? "active");
  }
  if (left.view === "workstreams" && right.view === "workstreams") {
    return (left.scope ?? "active") === (right.scope ?? "active");
  }
  if (left.view === "templates" && right.view === "templates") {
    return left.tab === right.tab;
  }
  if (left.view === "idea" && right.view === "idea") return left.ideaId === right.ideaId;
  if (left.view === "schedule-template" && right.view === "schedule-template") return left.templateId === right.templateId;
  if (left.view === "agent-template" && right.view === "agent-template") return left.templateId === right.templateId;
  if (left.view === "session" && right.view === "session") {
    return left.sessionId === right.sessionId && left.entry === right.entry && left.messageAnchor?.id === right.messageAnchor?.id;
  }
  if (left.view === "terminal" && right.view === "terminal") return left.terminalId === right.terminalId;
  if (left.view === "project" && right.view === "project") {
    return left.projectId === right.projectId;
  }
  if (left.view === "workstream" && right.view === "workstream") return left.workstreamId === right.workstreamId
    && left.itemId === right.itemId && left.dispatchId === right.dispatchId;
  return JSON.stringify(left) === JSON.stringify(right);
}

/**
 * AppShell：只负责骨架 —— Sidebar、RouterOutlet、
 * CommandPalette、全局事件与 Toast。导航先准备代码和首屏数据，页面保留后台刷新能力。
 */
export default function AppShell() {
  return <WorkspaceHub provider={desktopProvider}
    renderLocal={props => <LocalShell {...props} />} />;
}

function LocalShell({ picker, connection }: {
  picker: React.ReactNode; connection?: { origin: string; close: () => void };
}) {
  useAutoHideScrollbars();
  const [, startTransition] = useTransition();
  const [preparing, setPreparing] = useState(false);
  const showNavigationProgress = useLoadingDelay(preparing);
  const [navigation, setNavigation] = useState<NavigationState>({
    entries: [{ view: "overview" }],
    index: 0,
  });

  const [paletteOpen, setPaletteOpen] = useState(false);
  const [sidebarCollapsed, setSidebarCollapsed] = useState(
    () => localStorage.getItem("noending.sidebarCollapsed") === "true",
  );
  const [sidebarWidth, setSidebarWidth] = useState(() => {
    const saved = Number(localStorage.getItem("noending.sidebarWidth"));
    return Number.isFinite(saved) && saved >= 200 ? Math.min(360, saved) : 248;
  });
  const resizeSidebar = (width: number) => {
    const next = Math.max(200, Math.min(360, width));
    setSidebarWidth(next);
    localStorage.setItem("noending.sidebarWidth", String(next));
  };
  // 带 action 的导航每次都递增，页面据此响应「已在目标页」的重复命令
  const [actionSeq, setActionSeq] = useState(0);
  const seqRef = useRef(0);
  const navigationRequest = useRef(0);
  const pendingDestination = useRef<Route | null>(null);
  useEffect(() => () => { ++navigationRequest.current; }, []);
  const route = navigation.entries[navigation.index];
  const sessionSection = isSessionRoute(route);
  // Only keep a session page alive after the first visit.
  const lastSessionRoute = useRef<Route | null>(null);
  const currentRoute = useRef(route);
  const sessionRoute = sessionSection ? route : lastSessionRoute.current;
  useLayoutEffect(() => {
    currentRoute.current = route;
    if (route.view === "session") rememberSessionPage(route.sessionId, { ...route, messageAnchor: undefined });
    if (isSessionRoute(route)) lastSessionRoute.current = withoutAction(route);
  }, [route]);
  const isMac = /Macintosh|Mac OS X/.test(navigator.userAgent);
  const isWindows = /Windows/.test(navigator.userAgent);

  useEffect(() => {
    localStorage.setItem("noending.sidebarCollapsed", String(sidebarCollapsed));
  }, [sidebarCollapsed]);

  // Returning to the foreground is a freshness trigger, never a page-open
  // trigger. Ignore the initial focused event; startup already queued a pass.
  useEffect(() => {
    let wasBackgrounded = false;
    const unlisten = getCurrentWindow().onFocusChanged(({ payload: focused }) => {
      if (!focused) {
        wasBackgrounded = true;
      } else if (wasBackgrounded) {
        wasBackgrounded = false;
        void api.appForeground().catch((error) => {
          console.error("Failed to queue foreground ingestion", error);
        });
      }
    });
    return () => {
      void unlisten.then((stop) => stop());
    };
  }, []);

  const prepareDestination = useCallback((target: Route, commit: (route: Route) => void) => {
    if (isRemovedRoute(target)) return;
    const request = ++navigationRequest.current;
    pendingDestination.current = target;
    const ready = (route: Route) => {
      if (request === navigationRequest.current) {
        setPreparing(false);
        pendingDestination.current = null;
        if (!isRemovedRoute(route)) commit(route);
      }
    };
    const fail = (error: unknown) => {
      if (request === navigationRequest.current) { setPreparing(false); pendingDestination.current = null; showToast(`无法打开：${String(error)}`); }
    };
    try {
      const prepared = prepareNavigation(target);
      if (prepared instanceof Promise) { setPreparing(true); void prepared.then(ready).catch(fail); }
      else ready(prepared);
    } catch (error) { fail(error); }
  }, []);

  const navigate = useCallback((target: Route) => {
    prepareDestination(target, r => {
      startTransition(() => {
        setNavigation(current => {
          const entries = current.entries.slice(0, current.index + 1);
          const currentRoute = entries[entries.length - 1];
          if (sameRoute(currentRoute, r)) {
            entries[entries.length - 1] = r;
            return { entries, index: entries.length - 1 };
          }
          entries[entries.length - 1] = withoutAction(currentRoute);
          entries.push(r);
          return { entries, index: entries.length - 1 };
        });
        if ("action" in r && r.action) setActionSeq(++seqRef.current);
      });
    });
  }, [prepareDestination, startTransition]);

  useEffect(() => {
    let active = true;
    const report = (error: unknown) => {
      if (active) console.error("无法读取后台设置定位请求", error);
    };
    const consume = () => {
      if (!active) return;
      void api.takeBackgroundSettingsRequest().then(requested => {
        if (active && requested) navigate({ view: "settings", action: "background" });
      }).catch(report);
    };
    // 先订阅再取一次，补上原生窗口创建到 React 挂载之间的请求。
    const subscription = listen("background-settings-requested", consume);
    void subscription.then(consume, report);
    return () => {
      active = false;
      void subscription.then(stop => stop(), report);
    };
  }, [navigate]);

  // An async launch can finish after switching sections. Remember its result
  // for the session section without pulling the user away from another page.
  const navigateSession = useCallback((target: Route) => {
    if (isRemovedRoute(target)) return;
    if (isSessionRoute(currentRoute.current)) navigate(target);
    else if (isSessionRoute(target)) lastSessionRoute.current = target;
  }, [navigate]);

  useEffect(() => {
    const removed = (event: Event) => {
      const targets = (event as CustomEvent<RemovedTargets>).detail;
      if (pendingDestination.current && isRemovedRoute(pendingDestination.current)) {
        ++navigationRequest.current; pendingDestination.current = null; setPreparing(false);
      }
      clearReadResources([...(targets.sessionIds ?? []), ...(targets.workstreamIds ?? []), ...(targets.projectIds ?? [])]);
      for (const id of targets.sessionIds ?? []) {
        sessionDetailCache.delete(id);
      }
      if (targets.sessionIds?.length) clearSessionsCache();
      if (targets.projectIds?.length) { clearProjectDetailCache(); clearProjectCardsCache(); }
      if (targets.workstreamIds?.length) { clearWorkstreamCardsCache(); }
      const replacement: Route = targets.replacement && !isRemovedRoute(targets.replacement)
        ? targets.replacement : { view: "sessions" };
      if (lastSessionRoute.current && isRemovedRoute(lastSessionRoute.current)) lastSessionRoute.current = isSessionRoute(replacement)
        ? replacement : { view: "sessions" };
      setNavigation(current => {
        const entries: Route[] = [];
        let index = 0;
        current.entries.forEach((entry, originalIndex) => {
          const invalid = isRemovedRoute(entry);
          if (invalid && originalIndex !== current.index) return;
          const next = invalid ? replacement : entry;
          if (!entries.length || !sameRoute(entries[entries.length - 1], next)) entries.push(next);
          if (originalIndex === current.index) index = entries.length - 1;
        });
        return { entries, index };
      });
    };
    window.addEventListener(EVT_REMOVED, removed);
    return () => window.removeEventListener(EVT_REMOVED, removed);
  }, []);

  const goBack = useCallback((fallback?: Route) => {
    const index = navigation.index - 1;
    const target = index < 0 ? fallback : withoutAction(navigation.entries[index]);
    if (!target) { ++navigationRequest.current; pendingDestination.current = null; setPreparing(false); return; }
    prepareDestination(target, ready => startTransition(() => setNavigation(current => {
      if (current !== navigation) return current;
      if (index < 0) return { entries: [ready], index: 0 };
      const entries = current.entries.slice();
      entries[index] = ready;
      return { entries, index };
    })));
  }, [navigation, prepareDestination, startTransition]);

  const goForward = useCallback(() => {
    const index = navigation.index + 1;
    if (index >= navigation.entries.length) { ++navigationRequest.current; pendingDestination.current = null; setPreparing(false); return; }
    prepareDestination(withoutAction(navigation.entries[index]), ready => startTransition(() => setNavigation(current => {
      if (current !== navigation) return current;
      const entries = current.entries.slice();
      entries[index] = ready;
      return { entries, index };
    })));
  }, [navigation, prepareDestination, startTransition]);

  useEffect(() => {
    const h = (e: KeyboardEvent) => {
      const back = (e.altKey && e.key === "ArrowLeft") || (e.metaKey && e.key === "[");
      const forward = (e.altKey && e.key === "ArrowRight") || (e.metaKey && e.key === "]");
      if (!back && !forward) return;
      e.preventDefault();
      if (back) goBack();
      else goForward();
    };
    window.addEventListener("keydown", h);
    return () => window.removeEventListener("keydown", h);
  }, [goBack, goForward]);

  // ⌘K / Ctrl+K opens global search.
  useEffect(() => {
    const h = (e: KeyboardEvent) => {
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "k" && !e.isComposing && e.keyCode !== 229) {
        if (!paletteOpen && document.querySelector(".modal-backdrop:not([hidden] *)")) return;
        e.preventDefault();
        setPaletteOpen((v) => !v);
      }
    };
    window.addEventListener("keydown", h);
    return () => window.removeEventListener("keydown", h);
  }, [paletteOpen]);

  // Background ingestion / reconcile completion → 通知页面做定向刷新，
  // 不做整页刷新：页面通过 window 事件自行 invalidate。
  useEffect(() => {
    // 后台摄入的唯一完成事件（commands/ingestion.rs）。
    const un1 = listen("ingestion-completed", () => emitSynced());
    const un2 = listen("workspace-reconcile-completed", () => emitSynced());
    const unTasks = listen("tasks-changed", () => emitSynced());
    const unCli = listen("cli-data-changed", () => emitSynced());
    const unTemplateError = listen<string>("template-sync-error", ({ payload }) => {
      showToast(`模板已更新，部分运行工具的快捷入口未同步。${payload}`);
    });
    const unMailboxError = listen<{ session_id: string; error: string }>("mailbox-notification-error", ({ payload }) => {
      showToast(`来信已保存，提醒可能未送达。${payload.error}`);
    });
    // 终端集合或状态变化（spawn / exit / bind / close）→ Sidebar 的
    // 「运行中」列表自行重取；terminal-bound 有 payload，由终端视图直听。
    const un3 = listen("terminals-changed", () => {
      window.dispatchEvent(new CustomEvent(EVT_TERMINALS));
    });
    const unActivity = listen("terminal-activity", () => {
      window.dispatchEvent(new CustomEvent(EVT_TERMINAL_ACTIVITY));
    });
    return () => {
      unActivity.then(f => f());
      un1.then((f) => f());
      un2.then((f) => f());
      unTasks.then(f => f());
      unCli.then((f) => f());
      unTemplateError.then(f => f());
      unMailboxError.then(f => f());
      un3.then((f) => f());
    };
  }, []);

  return (
    <div style={{ "--sidebar-width": `${sidebarWidth}px` } as CSSProperties} className={`app${isMac ? " mac-titlebar" : ""}${isWindows ? " windows-titlebar" : ""}${sidebarCollapsed ? " sidebar-collapsed without-session-sidebar" : ""}`}>
      {showNavigationProgress && preparing && <div className="navigation-progress" role="status" aria-label="正在打开页面" />}
      <header className="app-titlebar">
        {(isMac || isWindows) && <div className="window-drag-region" data-tauri-drag-region />}
        <div className="history-controls" aria-label="页面导航">
          <button
            className="history-button"
            aria-label="返回上一页"
            title="返回上一页"
            disabled={navigation.index === 0}
            onClick={() => goBack()}
          >
            <Icon name="arrowLeft" />
          </button>
          <button
            className="history-button"
            aria-label="前进到下一页"
            title="前进到下一页"
            disabled={navigation.index >= navigation.entries.length - 1}
            onClick={goForward}
          >
            <Icon name="arrowRight" />
          </button>
          <button
            className="history-button"
            aria-label="查找"
            title={isMac ? "查找 (⌘K)" : "查找 (Ctrl+K)"}
            onClick={() => setPaletteOpen(true)}
          >
            <Icon name="search" />
          </button>
          <PanelToggle side="left" open={!sidebarCollapsed} label="侧边栏"
            controls="session-sidebar" onToggle={() => setSidebarCollapsed(value => !value)} />
          {sidebarCollapsed && (
            <button
              className="history-button"
              aria-label="新建会话"
              title="新建会话"
              onClick={() => navigate({ view: "new-session" })}
            >
              <Icon name="chatPlus" />
            </button>
          )}
        </div>
      </header>
      {isWindows && <WindowsWindowControls />}
      <NavigationRail workspacePicker={picker} route={route} navigate={navigate} />
      <ConversationDesk route={route} navigate={navigate}>
      <Sidebar
        route={route}
        navigate={navigate}
        collapsed={sidebarCollapsed}
      />
      {!sidebarCollapsed && <PanelResizer side="left" label="侧边栏宽度" controls="session-sidebar" value={sidebarWidth}
        min={200} max={360} defaultValue={248} onResize={resizeSidebar} className="sidebar-resizer" />}
      <div className="app-content">
        {/* 兜底只包内容区：页面（含它自己的弹窗）渲染抛错时侧栏与标题栏还在，
            用户能直接切走；resetKey 让路由一换就复位。 */}
        <ConversationPages hidden={!sessionSection} render={(other, open) =>
          <ErrorBoundary resetKey={JSON.stringify(other)}>
            <Router route={other} navigate={open} goBack={goBack} actionSeq={actionSeq} />
          </ErrorBoundary>}>
          {sessionRoute && (sessionSection || sessionRoute.view !== "linked") && <ErrorBoundary resetKey={JSON.stringify(withoutAction(sessionRoute))}>
            <Router route={sessionRoute} navigate={navigateSession} goBack={goBack} actionSeq={actionSeq} />
          </ErrorBoundary>}
        </ConversationPages>
        {!sessionSection && <ErrorBoundary resetKey={JSON.stringify(withoutAction(route))}>
          <Router route={route} navigate={navigate} goBack={goBack} actionSeq={actionSeq} />
        </ErrorBoundary>}
      </div>
      </ConversationDesk>
      {paletteOpen && (
        <CommandPalette onClose={() => setPaletteOpen(false)} navigate={navigate} />
      )}
      {connection && <WorkspaceAccess key={connection.origin} {...connection} />}
      <ToastHost />
      <LaunchDetailsHost />
    </div>
  );
}

function emitSynced() {
  window.dispatchEvent(new CustomEvent(EVT_SYNCED));
}
