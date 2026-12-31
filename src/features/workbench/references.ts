import { useSyncExternalStore } from "react";
import { viewState } from "../../hooks/useViewState";
import { showToast } from "../../components/Toast";

export type PanelContext = {
  id: string;
  title: string;
  kind: string;
  url?: string;
  appId?: string;
  target?: string;
};

type Reference = { title: string; text: string; selection?: boolean };
type State = {
  active?: Reference;
  // An explicit list (even empty) replaces automatic context for this draft.
  fixed?: Reference[];
};

const empty: State = {};
const listeners = new Set<() => void>();
function subscribe(notify: () => void) {
  listeners.add(notify);
  return () => { listeners.delete(notify); };
}

// Only local composers opt in. Never save panel data to persistent draft storage.
const key = (id: string) => `session.${id}.panelReferences`;
function read(id: string | null): State {
  return id && !id.startsWith("peer:") ? (viewState.get(key(id)) as State | undefined) ?? empty : empty;
}

function write(id: string, state: State) {
  if (!id || id.startsWith("peer:")) return;
  if (state.active || state.fixed) viewState.set(key(id), state);
  else viewState.delete(key(id));
  listeners.forEach(notify => notify());
}

// A page URL is a navigation capability. The model only gets an origin and
// the stable panel/app locator, never a signed path, query, hash or userinfo.
function origin(raw: string) {
  try {
    const url = new URL(raw);
    if (/^https?:$/.test(url.protocol) && !url.username && !url.password) return url.origin;
  } catch { /* A malformed address is not a model reference. */ }
  return "";
}

function redactLinks(text: string) {
  return text.replace(/[a-z][a-z\d+.-]{0,31}:\/\/[^\s<>"']+/gi, url => origin(url) || "[链接已隐藏]");
}

function metadata(text?: string) {
  if (!text) return "";
  const clean = text.replace(/[\p{Cc}\p{Cf}]/gu, " ").trim();
  if (/[?#]|(?:token|password|secret|signature|api[_-]?key)\s*[:=]/i.test(clean)) return "";
  const safe = redactLinks(clean);
  return safe.length <= 256 ? safe : "";
}

function summarize(value: PanelContext): Reference {
  const site = value.url && origin(value.url);
  const title = metadata(value.title) || site || "工作台";
  const fields = [
    ["类型", metadata(value.kind)], ["面板", metadata(value.id)],
    ["应用", metadata(value.appId)], ["目标", metadata(value.target)], ["来源", site],
  ];
  const details = fields.filter(([, v]) => v).map(([name, v]) => name + " " + v);
  return { title, text: ["工作台引用 · " + title, ...details].join("\n") };
}

export function setPanelContext(sessionId: string, value: PanelContext | null): void {
  const state = read(sessionId);
  const active = value ? summarize(value) : undefined;
  if (state.active?.text !== active?.text) write(sessionId, { ...state, active });
}

export function citePanelSelection(sessionId: string, text: string, detached = false): void {
  if (text.length > 16384) return showToast("选区过长，请缩短后再引用");
  const selection = redactLinks(text.trim().replace(/\r\n?/g, "\n").replace(/[\x00-\x08\x0b-\x1f\x7f]/g, ""));
  if (!selection.trim()) return;
  const { active: automatic, fixed = [] } = read(sessionId);
  const active = detached ? undefined : automatic;
  const ref = {
    title: "选区 · " + (active?.title ?? selection.split("\n", 1)[0].slice(0, 60)),
    text: (active ? active.text + "\n" : "") + "选区引用\n" + selection,
    selection: true,
  };
  if (fixed.some(item => item.text === ref.text)) return;
  // A selection already contains its source. Do not repeat a separately pinned header.
  write(sessionId, { active: automatic, fixed: [...fixed.filter(item => item !== active), ref] });
}

export function clearPanelReferences(sessionId: string) {
  write(sessionId, empty);
}

export function usePanelReferences(sessionId: string | null) {
  const state = useSyncExternalStore(subscribe, () => read(sessionId));
  const items = state.fixed ?? (state.active ? [state.active] : []);
  return {
    items,
    automatic: !state.fixed,
    pin: () => {
      if (sessionId && read(sessionId) === state) write(sessionId, { ...state, fixed: items });
    },
    remove: (item: Reference) => {
      if (sessionId && read(sessionId) === state) write(sessionId, { ...state, fixed: items.filter(r => r !== item) });
    },
    current: () => {
      const latest = read(sessionId);
      if (latest === state || (state.fixed && latest.fixed === state.fixed)) return true;
      showToast("工作台引用已变化，请确认后再发送");
      return false;
    },
    sent: () => {
      if (!sessionId) return;
      // A selection can arrive while a send is in flight. Consume only the
      // exact submitted objects and keep the latest live panel for next time.
      const latest = read(sessionId);
      if (!latest.fixed) return;
      const remaining = latest.fixed.filter(item => !items.includes(item));
      write(sessionId, { active: latest.active, fixed: remaining.length ? remaining : undefined });
    },
  };
}
export type PanelReferences = ReturnType<typeof usePanelReferences>;
