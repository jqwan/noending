import { useSyncExternalStore } from "react";
import { viewState } from "../../hooks/useViewState";
import { showToast } from "../../components/Toast";

type Source = { id: string; name: string };
export type PanelCitation = { sessionId: string; text: string; app?: Source | null };
type Reference = { title: string; text: string; appId?: string; pinned?: boolean };

const empty: Reference[] = [];
const listeners = new Set<() => void>();
function subscribe(notify: () => void) {
  listeners.add(notify);
  return () => { listeners.delete(notify); };
}

// Local, per-session drafts only. Never persist app content or attach it to a peer.
const key = (id: string) => `session.${id}.panelReferences`;
function read(id: string | null): Reference[] {
  return id && !id.startsWith("peer:") ? (viewState.get(key(id)) as Reference[] | undefined) ?? empty : empty;
}

function write(id: string, items: Reference[]) {
  if (!id || id.startsWith("peer:")) return;
  if (items.length) viewState.set(key(id), items);
  else viewState.delete(key(id));
  listeners.forEach(notify => notify());
}

function safeText(value: string) {
  return value.replace(/\r\n?/g, "\n").replace(/[\x00-\x08\x0b-\x1f\x7f]/g, "").trim()
    .replace(/[a-z][a-z\d+.-]{0,31}:\/\/[^\s<>"']+/gi, raw => {
      try {
        const url = new URL(raw);
        if (/^https?:$/.test(url.protocol) && !url.username && !url.password) return url.origin;
      } catch { /* Hide malformed links as well. */ }
      return "[链接已隐藏]";
    });
}

// Prefer the compact structured payload over its fallback rendering. Ignore
// protocol metadata and never interpret an app-provided field as host identity.
export function contextText(params: Record<string, unknown>): string {
  const { content, structuredContent: data } = params;
  let text: string;
  if (data !== undefined) {
    if (!data || typeof data !== "object" || Array.isArray(data) || !Object.keys(data).length) throw Error();
    text = JSON.stringify(data, (key, value) => {
      if (/^(?:authorization|cookie|password|secret|signature|(?:access[_-]?|refresh[_-]?)?token|api[_-]?key)$/i.test(key)) throw Error();
      return typeof value === "string" ? safeText(value) : value;
    });
  } else {
    if (!Array.isArray(content) || content.some(block => block?.type !== "text" || typeof block.text !== "string")) throw Error();
    text = safeText(content.map(block => block.text).join("\n"));
  }
  if (!text || new TextEncoder().encode(text).length > 16384) throw Error();
  return text;
}

// Labels are local. Leave opaque locators in the preview.
function appLabel(name: string, value: string) {
  const short = (s: unknown): s is string =>
    typeof s === "string" && !!s && s.length <= 40 && !/[\r\n]|[a-z0-9_-]{16,}/i.test(s);
  let hint = value;
  if (value.startsWith("{")) {
    try {
      hint = Object.values(JSON.parse(value)).filter(short).slice(0, 2).join(" · ");
    } catch { return name; }
  }
  return short(hint) && !hint.startsWith(name) ? name + " · " + hint : name;
}

export function citePanelSelection(sessionId: string, raw: string, app?: Source | null) {
  if (new TextEncoder().encode(raw).length > 16384) return showToast("选区过长，请缩短后再引用");
  const value = safeText(raw);
  if (!value) return;
  const name = app && !/[?#]|(?:token|password|secret|signature|api[_-]?key)\s*[:=]/i.test(app.name)
    ? safeText(app.name).replace(/[\p{C}\[\]]/gu, " ").trim() || "应用" : "应用";
  const title = app ? appLabel(name, value) : value.split("\n", 1)[0].slice(0, 60);
  const text = app && !value.startsWith(name + " · ") && !value.startsWith(`[${name}] `)
    ? `[${name}] ${value}` : value;
  const items = read(sessionId);
  const index = app ? items.findIndex(item => item.appId === app.id && !item.pinned) : -1;
  const duplicate = items.find(item => item.text === text && item.appId === app?.id);
  if (duplicate) {
    if (duplicate.pinned && index >= 0) write(sessionId, items.filter((_, i) => i !== index));
    return;
  }
  const ref = { title, text, appId: app?.id };
  write(sessionId, index < 0 ? [...items, ref] : items.map((item, i) => i === index ? ref : item));
}

export function clearPanelReferences(sessionId: string) {
  write(sessionId, empty);
}

export function usePanelReferences(sessionId: string | null) {
  const items = useSyncExternalStore(subscribe, () => read(sessionId));
  return {
    items,
    pin(item: Reference) {
      if (sessionId) write(sessionId, read(sessionId).map(r => r === item ? { ...r, pinned: true } : r));
    },
    remove(item: Reference) {
      if (sessionId) write(sessionId, read(sessionId).filter(r => r !== item));
    },
    current() {
      if (read(sessionId) === items) return true;
      showToast("工作台引用已变化，请确认后再发送");
      return false;
    },
    sent() {
      // A new update may have replaced a submitted reference while sending.
      if (sessionId && items.length) write(sessionId, read(sessionId).filter(r => !items.includes(r)));
    },
  };
}
export type PanelReferences = ReturnType<typeof usePanelReferences>;
