import { createContext, useContext, useEffect, useLayoutEffect, useRef, useState, type ReactNode } from "react";
import { sessionDisplayTitle } from "../features/sessions/sessionDisplay";
import { useLinked, type LinkedSource } from "../features/workspaces/linked";
import Icon from "../components/Icon";
import PanelResizer from "../components/PanelResizer";
import { showToast } from "../components/Toast";
import { EVT_REMOVED, isRemovedRoute } from "./removedTargets";
import { prepareNavigation } from "./navigation";
import type { Route } from "./routes";
import ConversationPicker from "./ConversationPicker";
import { ConversationPair, ConversationPane, conversationId, isConversation, type ChatRoute } from "./conversationPanes";
import "./conversationDesk.css";

type Saved = { route: ChatRoute; grant?: string };
type Navigate = (route: Route) => void;
type State = {
  route: Route; secondary?: ChatRoute; right: boolean;
  point: (right: boolean, focus?: boolean) => void;
  move: Navigate;
};
const Desk = createContext<State | null>(null);

function save(route: ChatRoute, peers: LinkedSource[]): Saved | undefined {
  if (route.view === "session") return isRemovedRoute(route) ? undefined : { route };
  const peer = peers.find(p => p.origin === route.origin);
  const grant = peer?.memory.grant;
  return grant && grant === peer?.grant && (peer?.state === "online" || peer?.state === "offline")
    ? { route, grant } : undefined;
}
function available(item: Saved, peers: LinkedSource[]) {
  const current = save(item.route, peers);
  return current && current.grant === item.grant;
}
function stable(route: ChatRoute): ChatRoute {
  return route.view === "session" ? { ...route, messageAnchor: undefined } :
    { ...route, target: { ...route.target, messageAnchor: undefined } };
}

// Keep a regular primary route with browser history. Only the companion chat
// has a second route. No terminal is launched or attached just to open a pane.
export function ConversationDesk({ route, navigate, children }: { route: Route; navigate: Navigate; children: ReactNode }) {
  const peers = useLinked();
  const [other, setOther] = useState<Saved>();
  const [right, setRight] = useState(false);
  const [picker, setPicker] = useState<"split" | "switch">();
  const [recent, setRecent] = useState<Saved[]>([]);
  const serial = useRef(0);
  const primary = isConversation(route) ? conversationId(route) : null;
  const duplicate = !!other && primary === conversationId(other.route);
  const denied = other && !available(other, peers);
  const secondary = primary && !duplicate && !denied ? other?.route : undefined;
  const point = (next: boolean, focus = false) => {
    setRight(next);
    if (!focus) return;
    requestAnimationFrame(() => {
      const area = document.getElementById(next ? "companion-chat" : "primary-chat");
      if (!area || area.hidden || area.closest("[hidden]")) return;
      const target = area.querySelector<HTMLElement>(".terminal-message-composer textarea:not(:disabled)") ??
        area.querySelector<HTMLElement>(".conversation-scroll");
      target?.focus({ preventScroll: true });
    });
  };
  const close = () => {
    serial.current++;
    setOther(undefined);
    setPicker(undefined);
    point(false, true);
  };
  useLayoutEffect(() => {
    serial.current++;
    setRight(false);
    setPicker(undefined);
    if (!isConversation(route)) return;
    const current = save(stable(route), peers);
    if (current) setRecent(old => [current, ...old.filter(item => conversationId(item.route) !== primary)].slice(0, 16));
  }, [route]);
  useEffect(() => {
    if (denied || duplicate) {
      setOther(undefined);
      setRight(false);
    }
    setRecent(old => old.some(item => !available(item, peers)) ? old.filter(item => available(item, peers)) : old);
  }, [denied, duplicate, peers]);
  useEffect(() => {
    const removed = () => {
      setOther(item => item && isRemovedRoute(item.route) ? undefined : item);
      setRecent(old => old.filter(item => !isRemovedRoute(item.route)));
    };
    window.addEventListener(EVT_REMOVED, removed);
    return () => window.removeEventListener(EVT_REMOVED, removed);
  }, []);
  const beside = (next: ChatRoute) => {
    setPicker(undefined);
    const selected = save(next, peers);
    if (!selected || !primary || !isConversation(next)) return;
    if (conversationId(next) === primary) { point(false, true); return; }
    const token = ++serial.current;
    const show = () => {
      if (token !== serial.current || isRemovedRoute(next)) return;
      setOther(selected);
      point(true, true);
    };
    const failed = (error: unknown) => {
      if (token === serial.current) showToast("无法并排打开会话，" + String(error));
    };
    try {
      const loaded = prepareNavigation(next);
      if (loaded instanceof Promise) void loaded.then(show, failed);
      else show();
    } catch (error) { failed(error); }
  };
  const move = (next: Route) => {
    if (secondary && isConversation(next) && conversationId(next) === conversationId(secondary)) {
      setOther(item => item && { ...item, route: next });
    } else navigate(next);
  };
  useEffect(() => {
    if (!primary) return;
    const keys = (event: KeyboardEvent) => {
      if (event.defaultPrevented || event.isComposing || event.keyCode === 229 || event.altKey || picker ||
        document.querySelector(".modal-backdrop:not([hidden] *), .popup-menu:not([hidden] *)")) return;
      if (event.ctrlKey && !event.metaKey && event.key === "Tab") {
        event.preventDefault();
        if (secondary) { point(!right, true); return; }
        const previous = recent.filter(item => available(item, peers) && conversationId(item.route) !== primary);
        if (event.shiftKey || !previous.length) setPicker("switch");
        else navigate(previous[0].route);
      } else if ((event.ctrlKey || event.metaKey) && !event.shiftKey && event.key === "\\") {
        event.preventDefault();
        if (secondary) close();
        else setPicker("split");
      }
    };
    window.addEventListener("keydown", keys);
    return () => window.removeEventListener("keydown", keys);
  });
  const pair = primary ? { primary, other: secondary ? conversationId(secondary) : null, choose: () => setPicker("split"), beside, close } : null;
  return <ConversationPair.Provider value={pair}>
    <Desk.Provider value={{ route, secondary, right: !!secondary && right, point, move }}>
      {children}
      {picker && primary && <ConversationPicker exclude={primary} recent={recent.map(item => conversationId(item.route)!)}
        split={picker === "split"} close={() => setPicker(undefined)}
        select={next => { setPicker(undefined); if (picker === "split") beside(next); else navigate(next); }} />}
    </Desk.Provider>
  </ConversationPair.Provider>;
}

const minimum = 366;
function title(route: Route) {
  return sessionDisplayTitle(route.view === "session" ? route.initialTitle : route.view === "linked" ? route.target.title : null);
}
export function ConversationPages({ children, render, hidden }: {
  children: ReactNode; render: (route: ChatRoute, navigate: Navigate) => ReactNode; hidden: boolean;
}) {
  const state = useContext(Desk)!;
  const pair = useContext(ConversationPair);
  const { secondary, right, point } = state;
  const container = useRef<HTMLDivElement>(null);
  const [width, update] = useState(0);
  const [ratio, resize] = useState(.5);
  useLayoutEffect(() => {
    const area = container.current;
    if (!secondary || !area) return;
    update(area.clientWidth);
    if (typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(() => update(area.clientWidth));
    observer.observe(area);
    return () => observer.disconnect();
  }, [!!secondary]);
  const narrow = !!secondary && width > 0 && width < minimum * 2 + 8;
  const space = width - 8;
  const left = Math.min(space - minimum, Math.max(minimum, Math.round(space * ratio)));
  return <div ref={container} className="chat-pages" hidden={hidden} data-paired={!!secondary || undefined}
    data-tabs={narrow || undefined}>
    {narrow && <div className="chat-tabs" role="group" aria-label="并排会话">
      <button className="btn small ghost" type="button" aria-pressed={!right} onClick={() => point(false, true)}>
        <span className="truncate">{title(state.route)}</span></button>
      <button className="btn small ghost" type="button" aria-pressed={right} onClick={() => point(true, true)}>
        <span className="truncate">{title(secondary)}</span></button>
      <button className="btn small icon-button ghost" type="button" aria-label="退出并排查看"
        title="退出并排查看" onClick={pair?.close}><Icon name="close" /></button>
    </div>}
    <ConversationPane.Provider value={{ right: false, active: !right && !hidden, visible: !hidden && !(narrow && right), split: !!secondary, tabs: narrow }}>
      <div className="session-content" id="primary-chat" hidden={hidden || narrow && right} data-current={!right || undefined}
        style={secondary && !narrow && width ? { flex: "0 0 " + left + "px" } : undefined}
        onPointerDownCapture={() => point(false)} onFocusCapture={() => point(false)}>
        {children}
      </div>
    </ConversationPane.Provider>
    {secondary && !narrow && width >= minimum * 2 + 8 && <div className="chat-divider">
      <PanelResizer side="left" label="并排会话宽度" controls="primary-chat" min={minimum} max={space - minimum}
        value={left} defaultValue={Math.round(space / 2)} onResize={next => resize(next / space)} />
    </div>}
    {secondary && <ConversationPane.Provider value={{ right: true, active: right, visible: !narrow || right, split: true, tabs: narrow }}>
      <div className="session-content" id="companion-chat" hidden={narrow && !right} data-current={right || undefined}
        onPointerDownCapture={() => point(true)} onFocusCapture={() => point(true)}>
        {render(secondary, state.move)}
      </div>
    </ConversationPane.Provider>}
  </div>;
}
