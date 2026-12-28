import { createContext, useContext } from "react";
import Icon from "../components/Icon";
import type { Route } from "./routes";

export type ChatRoute = Extract<Route, { view: "session" | "linked" }>;
export function conversationId(route: Route) {
  if (route.view === "session") return JSON.stringify([null, route.sessionId]);
  if (route.view === "linked" && route.target.kind === "session" && route.target.id)
    return JSON.stringify([route.origin, route.target.id]);
  return null;
}

export function isConversation(route: Route): route is ChatRoute {
  return route.view === "session" ? route.entry === "conversation" :
    route.view === "linked" && route.target.kind === "session" && !!route.target.id &&
      (!route.target.entry || route.target.entry === "conversation");
}

export type Pair = {
  primary: string;
  other: string | null;
  choose: () => void;
  beside: (route: ChatRoute) => void;
  close: () => void;
};
export const ConversationPair = createContext<Pair | null>(null);
export const ConversationPane = createContext({ active: true, visible: true, right: false, split: false, tabs: false });
export const useConversationPane = () => useContext(ConversationPane);

export function SplitButton() {
  const pair = useContext(ConversationPair);
  const { right, tabs } = useConversationPane();
  if (!pair || right && tabs) return null;
  const label = right ? "退出并排查看" : pair.other ? "更换并排会话" : "并排查看会话";
  return <button type="button" className="btn ghost icon-button chat-split-button"
    title={right ? label : label + (/Mac/.test(navigator.userAgent) ? " (⌘\\)" : " (Ctrl+\\)")}
    aria-label={label} onClick={right ? pair.close : pair.choose}>
    <Icon name={right ? "close" : "splitView"} />
  </button>;
}
