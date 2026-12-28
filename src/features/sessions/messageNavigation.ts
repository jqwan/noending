import type { Route } from "../../app/routes";
import { readViewPreference, writeViewPreference } from "../../hooks/useViewState";
import type { LinkedSource } from "../workspaces/linked";

export type MessagePosition = { id: string; ordinal?: number };
export type MessageMatches = { query: string; hits: MessagePosition[]; more: boolean; pages?: number[] };
export type MessageAnchor = MessagePosition & { requestId: number; grant?: string; search?: MessageMatches };
export type MessageScope = { sessionId: string; remote?: { origin: string; grant: string } };

let nextRequest = 0;

export function messageDestination(scope: MessageScope, position: MessagePosition, search?: MessageMatches, title?: string): Route {
  const { sessionId, remote } = scope;
  const messageAnchor: MessageAnchor = { ...position, requestId: ++nextRequest, search };
  if (remote) return { view: "linked", origin: remote.origin,
    target: { kind: "session", id: sessionId, title, entry: "conversation", messageAnchor: { ...messageAnchor, grant: remote.grant } } };
  return { view: "session", sessionId, entry: "conversation", initialTitle: title, messageAnchor };
}

// A link is a locator in this app, never a command or a network address. Bind
// a linked workspace to an opaque alias so neither host nor grant is copied.
function linkAlias(remote: NonNullable<MessageScope["remote"]>, create: boolean) {
  const key = "messageLink." + JSON.stringify([remote.origin, remote.grant]);
  const value = readViewPreference<string>(key, "", (v): v is string => typeof v === "string" && /^[a-f0-9-]{36}$/.test(v));
  if (value || !create) return value;
  const alias = crypto.randomUUID();
  writeViewPreference(key, alias);
  return alias;
}

export function messageLink({ sessionId, remote }: MessageScope, { id, ordinal }: Required<MessagePosition>) {
  return `noending://message/${remote ? linkAlias(remote, true) : "local"}/${sessionId}/${id}/${ordinal}`;
}

export function resolveMessageLink(value: string, sources: LinkedSource[], sessionId?: string, origin?: string) {
  const match = /^noending:\/\/message\/(local|[a-f0-9-]{36})\/([\w-]{1,128})\/([\w-]{1,128})\/([1-9]\d{0,14})$/.exec(value);
  if (!match || (sessionId && match[2] !== sessionId)) return;
  const [, alias, session, id, at] = match;
  const position = { id, ordinal: Number(at) };
  if (alias === "local") return origin ? undefined : { scope: { sessionId: session }, position };
  if (sessionId && !origin) return;
  const source = sources.find(s => (!origin || s.origin === origin) && s.state === "online" && s.grant &&
    s.grant === s.memory.grant && linkAlias({ origin: s.origin, grant: s.grant }, false) === alias);
  if (!source?.grant) return;
  return { scope: { sessionId: session, remote: { origin: source.origin, grant: source.grant } }, position,
    name: source.name, title: source.sessions.find(s => s.id === session)?.title ?? undefined };
}
