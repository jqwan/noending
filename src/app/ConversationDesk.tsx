import { createContext, useContext, useEffect, useLayoutEffect, useRef, useState, type ReactNode } from "react";
import { useSessionTerminals } from "../features/sessions/useSessionTerminals";
import { preferredTerminal, terminalDestination } from "../features/sessions/sessionNavigation";
import { sessionDisplayTitle } from "../features/sessions/sessionDisplay";
import { useLinked, type LinkedSource } from "../features/workspaces/linked";
import { beginPaneDrag } from "./paneDrag";
import { deskLayout, gutter, minWidth, minHeight, tabHeight, tracks } from "./deskLayout";
import PanelResizer from "../components/PanelResizer";
import { showToast } from "../components/Toast";
import { EVT_REMOVED, isRemovedRoute } from "./removedTargets";
import { prepareNavigation } from "./navigation";
import type { Route } from "./routes";
import ConversationPicker from "./ConversationPicker";
import { ConversationPair, ConversationPane, conversationId, isConversation, type ChatRoute, type SplitTarget } from "./conversationPanes";
import "./conversationDesk.css";

type Saved = { route: ChatRoute; grant?: string };
type Navigate = (route: Route) => void;
type Slot = { key: number; saved?: Saved };
type Page = { key: number; route: Route; main: boolean; id: string | null };
type State = {
  pages: Page[]; current: number; zoomed: boolean;
  point: (key: number, focus?: boolean) => void;
  move: (key: number, next: Route) => void;
  swap: (source: number, target: number) => void;
};
const Desk = createContext<State | null>(null);

function save(route: ChatRoute, peers: LinkedSource[]): Saved | undefined {
  if (route.view !== "linked") return isRemovedRoute(route) ? undefined : { route };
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
  if (route.view === "terminal") return route;
  return route.view === "session" ? { ...route, messageAnchor: undefined } :
    { ...route, target: { ...route.target, messageAnchor: undefined } };
}

// Only the main pane contributes to browser history. A split can show an
// existing terminal, but never launches one just to match the other pane.
export function ConversationDesk({ route, navigate, children }: { route: Route; navigate: Navigate; children: ReactNode }) {
  const peers = useLinked();
  // The slot without a saved route follows AppShell's history. Stable keys
  // keep mounted editors and terminal attachments alive when slots move.
  const [slots, setSlots] = useState<Slot[]>([{ key: 0 }]);
  const [active, setActive] = useState(0);
  const [zoomed, setZoomed] = useState(false);
  const [picker, setPicker] = useState<"split" | "switch">();
  const [recent, setRecent] = useState<Saved[]>([]);
  const sequence = useRef(0);
  const serial = useRef(0);
  const promotion = useRef<number>();
  const { terminals } = useSessionTerminals(route.view === "terminal" || slots.some(s => s.saved?.route.view === "terminal"));
  const paneId = (current: Route) => {
    if (current.view !== "terminal") return conversationId(current);
    const live = terminals.find(t => t.terminal_id === current.terminalId);
    return conversationId(live ? { ...current, initialSessionId: live.session_id ?? undefined } : current);
  };
  const primary = paneId(route);
  const mainKey = slots.find(s => !s.saved)!.key;
  const promoted = slots.find(s => s.key === promotion.current && s.saved && primary === paneId(s.saved.route));
  const main = promoted?.key ?? mainKey;
  const seen = new Set([primary]);
  const valid: Slot[] = [];
  for (const slot of slots) {
    if (slot.key === main) valid.push(slot.saved ? { key: main } : slot);
    else if (slot.saved && available(slot.saved, peers)) {
      const id = paneId(slot.saved.route);
      if (!seen.has(id)) { valid.push(slot); seen.add(id); }
    }
  }
  const pages = valid.filter(s => primary || !s.saved).map(({ key, saved }) => ({
    key, route: saved?.route ?? route, main: !saved, id: saved ? paneId(saved.route) : primary,
  }));
  const current = pages.find(s => s.key === active) ?? pages.find(s => s.main)!;
  const split = pages.length > 1;
  const point = (key: number, focus = false) => {
    setActive(key);
    if (!focus) return;
    requestAnimationFrame(() => {
      const area = document.getElementById("chat-slot-" + key);
      if (!area?.hasAttribute("data-current") || area.closest("[hidden]")) return;
      const target = area.querySelector<HTMLElement>(".terminal-message-composer textarea:not(:disabled)") ??
        area.querySelector<HTMLElement>(".xterm textarea, .conversation-scroll") ??
        area.querySelector<HTMLElement>(".page-head button[aria-pressed=true]");
      target?.focus({ preventScroll: true });
    });
  };
  useLayoutEffect(() => {
    if (valid.length !== slots.length) setSlots(valid);
    if (!valid.some(s => s.key === active)) setActive(main);
    if (valid.length === 1) setZoomed(false);
  }, [slots, valid.length, main, active]);
  useLayoutEffect(() => {
    serial.current++;
    promotion.current = undefined;
    setActive(main);
    setPicker(undefined);
    if (!isConversation(route)) { setZoomed(false); return; }
    const entry = save(stable(route), peers);
    if (entry) setRecent(old => [entry, ...old.filter(item => conversationId(item.route) !== primary)].slice(0, 16));
  }, [route]);
  useEffect(() => {
    setRecent(old => old.some(item => !available(item, peers)) ? old.filter(item => available(item, peers)) : old);
  }, [peers]);
  useEffect(() => {
    const removed = () => {
      setSlots(old => old.filter(s => !s.saved || !isRemovedRoute(s.saved.route)));
      setRecent(old => old.filter(item => !isRemovedRoute(item.route)));
    };
    window.addEventListener(EVT_REMOVED, removed);
    return () => window.removeEventListener(EVT_REMOVED, removed);
  }, []);
  const close = (key: number) => {
    if (!split) return;
    serial.current++;
    setPicker(undefined);
    setZoomed(false);
    const i = pages.findIndex(p => p.key === key);
    const next = pages[i + 1] ?? pages[i - 1];
    if (!next) return;
    if (key === main) {
      // Promote only after navigation succeeds. Keep every pane intact on failure.
      promotion.current = next.key;
      navigate(next.route);
    } else {
      setSlots(old => old.filter(s => s.key !== key));
      point(next.key, true);
    }
  };
  const zoom = (key: number) => {
    if (!split) return;
    point(key, true);
    setZoomed(value => !value);
  };
  const swap = (source: number, target: number) => {
    if (source === target) return;
    setSlots(old => {
      const a = old.find(s => s.key === source);
      const b = old.find(s => s.key === target);
      return a && b ? old.map(s => s === a ? b : s === b ? a : s) : old;
    });
    point(source, true);
  };
  function pairedPage(next: ChatRoute, from: Route): ChatRoute {
    if (next.view === "terminal") return next;
    if (from.view === "terminal" && next.view === "session") {
      const selected = preferredTerminal(next.sessionId, terminals.filter(t => t.live && t.session_id === next.sessionId));
      if (selected) return terminalDestination(selected);
    }
    if ((from.view === "session" && !from.entry) || (from.view === "linked" && from.target.entry === "detail")) {
      return next.view === "session" ? { ...next, entry: undefined }
        : { ...next, target: { ...next.target, entry: "detail" } };
    }
    return next;
  }
  const beside = (candidate: ChatRoute, target?: SplitTarget) => {
    setPicker(undefined);
    const next = pairedPage(candidate, pages.find(p => p.key === target?.key)?.route ?? current.route);
    const selected = save(next, peers);
    if (!selected || !primary) return;
    const token = serial.current;
    const existing = pages.find(p => p.id === paneId(next));
    if (existing) {
      serial.current++;
      if (target && target.key !== existing.key) swap(existing.key, target.key);
      else point(existing.key, true);
      return;
    }
    // Multiple quick additions may prepare out of order. Reserve the order
    // at click time, without letting a slow response take back focus.
    const key = ++sequence.current;
    const show = (prepared: Route) => {
      if (token !== serial.current || isRemovedRoute(next) || !isConversation(prepared)) return;
      setSlots(old => {
        const index = target ? old.findIndex(s => s.key === target.key) : old.findIndex(s => s.key > key);
        const at = index < 0 ? old.length : index + (target && !target.before ? 1 : 0);
        return [...old.slice(0, at), { key, saved: { ...selected, route: prepared } }, ...old.slice(at)];
      });
      if (key === sequence.current) {
        setZoomed(false);
        point(key, true);
      }
    };
    const failed = (error: unknown) => {
      if (token === serial.current) showToast("无法添加分屏，" + String(error));
    };
    try {
      const loaded = prepareNavigation(next);
      if (loaded instanceof Promise) void loaded.then(show, failed);
      else show(loaded);
    } catch (error) { failed(error); }
  };
  const move = (key: number, next: Route) => {
    if (isRemovedRoute(next)) return;
    serial.current++;
    if (!split || !isConversation(next)) return navigate(next);
    const dest = pages.find(p => p.id === paneId(next))?.key ?? key;
    if (dest === main) { point(main); navigate(next); return; }
    const saved = save(next, peers);
    if (!saved) return;
    setSlots(old => old.map(s => s.key === dest ? { key: dest, saved } : s));
    point(dest);
  };
  const select = (next: Route, focusExisting = false) => {
    const existing = split && focusExisting && pages.find(p => p.id === paneId(next));
    if (existing) { serial.current++; point(existing.key, true); return; }
    move(current.key, next);
  };
  useEffect(() => {
    if (!primary) return;
    const keys = (event: KeyboardEvent) => {
      if (event.defaultPrevented || event.isComposing || event.keyCode === 229 || event.altKey || picker ||
        document.querySelector(".modal-backdrop:not([hidden] *), .popup-menu:not([hidden] *)")) return;
      if (event.ctrlKey && !event.metaKey && event.key === "Tab") {
        event.preventDefault();
        event.stopPropagation();
        if (split) {
          const index = (pages.indexOf(current) + (event.shiftKey ? -1 : 1) + pages.length) % pages.length;
          point(pages[index].key, true);
          return;
        }
        const previous = recent.filter(item => available(item, peers) && paneId(item.route) !== primary);
        if (event.shiftKey || !previous.length) setPicker("switch");
        else navigate(previous[0].route);
      } else if ((event.ctrlKey || event.metaKey) && !event.shiftKey && event.key === "\\") {
        if (event.ctrlKey && event.target instanceof Element && event.target.closest(".xterm")) return;
        event.preventDefault();
        event.stopPropagation();
        setPicker("split");
      }
    };
    window.addEventListener("keydown", keys, true);
    return () => window.removeEventListener("keydown", keys, true);
  });
  const ids = pages.map(p => p.id!);
  const pair = primary && current.id ? {
    ids, current: current.id, select, choose: () => setPicker("split"), beside, close, zoom,
  } : null;
  return <ConversationPair.Provider value={pair}>
    <Desk.Provider value={{ pages, current: current.key, zoomed: split && zoomed, point, move, swap }}>
      {children}
      {picker && primary && <ConversationPicker exclude={ids} recent={recent.map(item => conversationId(item.route)!)}
        split={picker === "split"} close={() => setPicker(undefined)}
        select={next => { setPicker(undefined); if (picker === "split") beside(next); else navigate(next); }} />}
    </Desk.Provider>
  </ConversationPair.Provider>;
}

function title(route: Route) {
  return sessionDisplayTitle(route.view === "session" || route.view === "terminal" ? route.initialTitle : route.view === "linked" ? route.target.title : null);
}

export function ConversationPages({ children, render, hidden }: {
  children: ReactNode; render: (route: ChatRoute, navigate: Navigate) => ReactNode; hidden: boolean;
}) {
  const { pages, current, zoomed, point, move, swap } = useContext(Desk)!;
  const desk = useContext(ConversationPair);
  const split = pages.length > 1;
  const container = useRef<HTMLDivElement>(null);
  const [{ width, height }, update] = useState({ width: 0, height: 0 });
  const [sizes, resize] = useState<Record<string, number[]>>({});
  const [extra, setExtra] = useState<number>();
  useLayoutEffect(() => {
    const area = container.current;
    if (!split || !area) return;
    const measure = () => update({ width: area.clientWidth, height: area.clientHeight });
    measure();
    if (typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(measure);
    observer.observe(area);
    return () => observer.disconnect();
  }, [split]);
  const { columns, rows, capacity } = deskLayout(zoomed ? 1 : pages.length, width, height);
  const tabs = pages.length > capacity && !zoomed;
  // Keep the visible set stable on focus changes. Only the final cell needs
  // to rotate when the user asks for a tab outside the visible set.
  const visible = pages.slice(0, capacity);
  if (zoomed || tabs) {
    const anchor = pages.slice(0, capacity - 1);
    const overflow = pages.slice(capacity - 1);
    const selected = overflow.find(p => p.key === current) ?? overflow.find(p => p.key === extra) ?? overflow[0];
    visible.splice(0, visible.length, ...anchor, selected);
  }
  useLayoutEffect(() => {
    if (tabs && visible[visible.length - 1]?.key === current) setExtra(current);
    if (!tabs && !zoomed) setExtra(undefined);
    if (tabs) container.current?.querySelector<HTMLElement>('.chat-tabs [aria-pressed="true"]')?.scrollIntoView?.({ block: "nearest", inline: "nearest" });
  }, [tabs, current, capacity, zoomed, pages.length]);
  const tall = capacity === 3 && rows === 2;
  const shape = columns + "x" + rows + (tall ? "-tall" : "");
  const dividers: ReactNode[] = [];
  const axis = (horizontal: boolean, length: number, count: number, min: number) => {
    if (count === 1) return "minmax(0,1fr)";
    const name = shape + (horizontal ? "-y" : "-x");
    const defaults = Array.from({ length: count - 1 }, (_, i) => tall && !horizontal ? .56 : (i + 1) / count);
    const span = length - (count - 1) * gutter;
    const pixels = tracks(length, count, min, sizes[name] ?? defaults);
    const edges = pixels.map((_, i) => pixels.slice(0, i + 1).reduce((n, w) => n + w, 0));
    for (let i = 0; i < count - 1; i++) {
      const a = (edges[i - 1] ?? 0) + min;
      const b = edges[i + 1] - min;
      const track = 2 * i + 2;
      dividers.push(<div key={name + i} className="chat-divider"
        style={horizontal ? { gridRow: track, gridColumn: tall ? 3 : "1 / -1" } : { gridColumn: track, gridRow: "1 / -1" }}>
        <PanelResizer side={horizontal ? "top" : "left"} label={horizontal ? "分屏高度" : "分屏宽度"}
          controls={"chat-slot-" + visible[horizontal && tall ? 1 : i].key} min={a} max={b}
          value={edges[i]} defaultValue={Math.round(span * defaults[i])}
          onResize={next => {
            const ratios = edges.slice(0, -1).map((v, j) => (i === j ? next : v) / span);
            resize(old => ({ ...old, [name]: ratios }));
          }} />
      </div>);
    }
    return pixels.map(n => n + "px").join(" " + gutter + "px ");
  };
  const template = split && !zoomed && width > 0 ? {
    gridTemplateColumns: axis(false, width, columns, minWidth),
    gridTemplateRows: axis(true, height - (tabs ? tabHeight : 0), rows, minHeight),
  } : undefined;
  return <div ref={container} className="chat-pages" hidden={hidden} data-paired={split || undefined}
    data-zoomed={zoomed || undefined} data-tabs={tabs || undefined} style={{ ...template, paddingTop: tabs ? tabHeight : undefined }}>
    {tabs && <div className="chat-tabs" role="group" aria-label="分屏会话">
      {pages.map(p => <button key={p.key} className="btn small ghost" type="button" title={title(p.route)}
        aria-pressed={current === p.key} onClick={() => point(p.key, true)}>
        <span className="truncate">{title(p.route)}</span></button>)}
    </div>}
    {pages.map(page => {
      const { key } = page;
      const index = visible.indexOf(page);
      const active = current === key && !hidden;
      const shown = index >= 0 && !hidden;
      const gridColumn = tall ? index === 0 ? 1 : 3 : 1 + 2 * (index % columns);
      const gridRow = tall ? index === 0 ? "1 / -1" : index === 1 ? 1 : 3 : 1 + 2 * Math.floor(index / columns);
      return <ConversationPane.Provider key={key} value={{ key, main: page.main, active, visible: shown, split, zoomed }}>
        <div className="session-content" id={"chat-slot-" + key} data-chat-slot={key} hidden={!shown}
          data-current={active || undefined} style={template && shown ? { gridColumn, gridRow } : undefined}
          onPointerDownCapture={event => {
            point(key);
            if (split && !zoomed && (event.target as Element).closest(".page-title"))
              beginPaneDrag(event, key, target => swap(key, target));
          }}
          onDoubleClick={event => {
            if (split && (event.target as Element).closest(".page-title")) desk?.zoom(key);
          }}
          onFocusCapture={() => point(key)}>
          {page.main ? children : isConversation(page.route) && render(page.route, next => move(key, next))}
        </div>
      </ConversationPane.Provider>;
    })}
    {dividers}
  </div>;
}
