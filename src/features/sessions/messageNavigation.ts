import type { Route } from "../../app/routes";
import { readViewPreference, writeViewPreference } from "../../hooks/useViewState";
import type { LinkedSource } from "../workspaces/linked";

export type MessagePosition = { id: string; ordinal?: number };
export type MessageMatches = { query: string; hits: MessagePosition[]; more: boolean; pages?: number[] };
export type MessageAnchor = MessagePosition & { requestId: number; grant?: string; search?: MessageMatches };
export type MessageScope = { sessionId: string; remote?: { origin: string; grant: string } };
export type InlineMessageRef =
  | { from: number; to: number; kind: "link"; value: string; ordinal: number }
  | { from: number; to: number; kind: "ordinal"; value: string; ordinal: number }
  | { from: number; to: number; kind: "url"; value: string; href: string };

const MESSAGE_LINK_BODY = "noending:\\/\\/message\\/(?:local|[a-f0-9-]{36})\\/[\\w-]{1,128}\\/[\\w-]{1,128}\\/[1-9]\\d{0,14}";
const MESSAGE_LINK_EXACT = /^noending:\/\/message\/(local|[a-f0-9-]{36})\/([\w-]{1,128})\/([\w-]{1,128})\/([1-9]\d{0,14})$/;
const MESSAGE_ANCHOR_EXACT = /^#(?:msg|message)-([1-9]\d{0,14})$/i;
const SAFE_HTTP_PREFIX = /^https?:\/\//i;
const INLINE_REF_PATTERN = new RegExp(
  `(${MESSAGE_LINK_BODY})`
  + `|(https?:\\/\\/[^\\s<>"'。，；！？、」』】》）\\u0000-\\u001f\\u007f]+)`
  + `|(第[ \\t]*([1-9]\\d{0,14})[ \\t]*条消息)`
  + `|(消息[ \\t]*#[ \\t]*([1-9]\\d{0,14}))`
  + `|((?:message|msg)[ \\t]*#[ \\t]*([1-9]\\d{0,14}))`,
  "giu",
);

export function parseExternalUrl(raw: string): string | undefined {
  const trimmed = raw.trim();
  if (!trimmed || !SAFE_HTTP_PREFIX.test(trimmed) || /[\s\u0000-\u001f\u007f]/.test(trimmed)) return;
  try {
    const url = new URL(trimmed);
    if ((url.protocol !== "http:" && url.protocol !== "https:") || url.username || url.password) return;
    return url.href;
  } catch {
    return;
  }
}

export function parseMessageOrdinal(raw: string): number | undefined {
  const match = MESSAGE_ANCHOR_EXACT.exec(raw.trim());
  if (!match) return;
  const ordinal = Number(match[1]);
  return Number.isSafeInteger(ordinal) && ordinal > 0 ? ordinal : undefined;
}

export function parseMessageLinkOrdinal(raw: string): number | undefined {
  const match = MESSAGE_LINK_EXACT.exec(raw.trim());
  if (!match) return;
  const ordinal = Number(match[4]);
  return Number.isSafeInteger(ordinal) && ordinal > 0 ? ordinal : undefined;
}

function trimTrailingUrlPunctuation(raw: string) {
  // Count each delimiter once, including on long pasted log lines.
  let round = 0, square = 0, brace = 0;
  for (const ch of raw) {
    if (ch === "(") round++;
    if (ch === ")") round--;
    if (ch === "[") square++;
    if (ch === "]") square--;
    if (ch === "{") brace++;
    if (ch === "}") brace--;
  }
  let end = raw.length;
  while (end) {
    const ch = raw[end - 1];
    if (ch === ")" && round < 0) round++;
    else if (ch === "]" && square < 0) square++;
    else if (ch === "}" && brace < 0) brace++;
    else if (!".,;:!?。，；：！？、」』】》’”）〉".includes(ch)) break;
    end--;
  }
  return raw.slice(0, end);
}

/**
 * Find explicit references inside plain text. Bare `#123`, `PR #42`, `issue #12`
 * and malformed/extra-segment `noending://` strings are intentionally ignored.
 */
export function findInlineReferences(text: string): InlineMessageRef[] {
  const refs: InlineMessageRef[] = [];
  INLINE_REF_PATTERN.lastIndex = 0;
  let match: RegExpExecArray | null;
  while ((match = INLINE_REF_PATTERN.exec(text)) !== null) {
    const from = match.index;
    const raw = match[0];
    const prev = from > 0 ? text[from - 1] : "";
    if (match[1]) {
      const to = from + raw.length;
      const next = to < text.length ? text[to] : "";
      if (/[A-Za-z0-9_./?&#=-]/.test(prev) || /[A-Za-z0-9_./?&#=-]/.test(next)) continue;
      const ordinal = parseMessageLinkOrdinal(raw);
      if (ordinal !== undefined) refs.push({ from, to, kind: "link", value: raw, ordinal });
    } else if (match[2]) {
      if (/[A-Za-z0-9_./?&#=-]/.test(prev)) continue;
      const value = trimTrailingUrlPunctuation(raw);
      const href = parseExternalUrl(value);
      if (href) refs.push({ from, to: from + value.length, kind: "url", value, href });
    } else if (match[3] || match[5] || match[7]) {
      const ordinalText = match[4] ?? match[6] ?? match[8];
      const to = from + raw.length;
      const next = to < text.length ? text[to] : "";
      if (match[7]) {
        if (/[A-Za-z0-9_./-]/.test(prev)) continue;
      } else if (/[A-Za-z0-9_]/.test(prev)) {
        continue;
      }
      if (/[A-Za-z0-9_]/.test(next) || (next === "." && /[0-9]/.test(text[to + 1] ?? ""))) continue;
      const ordinal = Number(ordinalText);
      if (Number.isSafeInteger(ordinal) && ordinal > 0) {
        refs.push({ from, to, kind: "ordinal", value: raw, ordinal });
      }
    }
  }
  return refs;
}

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
  const match = MESSAGE_LINK_EXACT.exec(value);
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

// A message in a transcript may link to another session in the same grant only.
export function resolveScopedMessageLink(value: string, sources: LinkedSource[], current: MessageScope) {
  const link = resolveMessageLink(value.trim(), sources, undefined, current.remote?.origin);
  if (link && link.scope.remote?.grant === current.remote?.grant) return link;
}
