import { createContext, useContext } from "react";
import Icon from "../components/Icon";
import type { Route } from "./routes";

export type ChatRoute = Extract<Route, { view: "session" | "linked" | "terminal" }>;
export function conversationId(route: Route) {
  if (route.view === "terminal") return route.initialSessionId
    ? JSON.stringify([null, route.initialSessionId]) : JSON.stringify(["terminal", route.terminalId]);
  if (route.view === "session") return JSON.stringify([null, route.sessionId]);
  if (route.view === "linked" && route.target.kind === "session" && route.target.id)
    return JSON.stringify([route.origin, route.target.id]);
  return null;
}

export function isConversation(route: Route): route is ChatRoute {
  return conversationId(route) !== null;
}

export type SplitTarget = { key: number; before: boolean };
export type PaneActions = {
  ids: string[];
  choose: () => void;
  beside: (route: ChatRoute, target?: SplitTarget) => void;
  current: string;
  select: (route: Route, focusExisting?: boolean) => void;
  close: (key: number) => void;
  zoom: (key: number) => void;
};
export const ConversationPair = createContext<PaneActions | null>(null);
export const ConversationPane = createContext({ key: 0, active: true, visible: true, main: true, split: false, zoomed: false });
export const useConversationPane = () => useContext(ConversationPane);

export function SplitButton() {
  const desk = useContext(ConversationPair);
  const pane = useConversationPane();
  if (!desk) return null;
  return <>
    {pane.zoomed && <button type="button" className="btn ghost icon-button" title="恢复分屏" aria-label="恢复分屏"
      onClick={() => desk.zoom(pane.key)}><Icon name="minimize" /></button>}
    <button type="button" className="btn ghost icon-button chat-split-button"
      title={"添加分屏" + (/Mac/.test(navigator.userAgent) ? " (⌘\\)" : " (Ctrl+\\)")}
      aria-label="添加分屏" onClick={desk.choose}><Icon name="splitView" /></button>
    {pane.split && <button type="button" className="btn ghost icon-button chat-split-close"
      title="关闭分屏，保留运行中的终端" aria-label="关闭分屏" onClick={() => desk.close(pane.key)}>
      <Icon name="close" />
    </button>}
  </>;
}
