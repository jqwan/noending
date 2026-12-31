import { createContext, useContext, useLayoutEffect, useMemo, useRef, useState, type KeyboardEvent, type ReactNode } from "react";
import { Modal, copyToClipboard } from "../../components/common";
import DialogActions from "../../components/DialogActions";
import Icon from "../../components/Icon";
import PopupMenu, { PopupMenuItem } from "../../components/PopupMenu";
import { showToast } from "../../components/Toast";
import { readViewPreference, useViewState, writeViewPreference } from "../../hooks/useViewState";
import { api } from "../../api";
import type { MobileApi } from "../../mobile/contracts";
import type { Route } from "../../app/routes";
import { messageDestination, messageLink, resolveScopedMessageLink, type MessageAnchor, type MessageMatches, type MessageScope } from "./messageNavigation";
import { MessageReferenceOpen, type MessageReferenceHandler, type MessageReferenceTarget } from "./MessageMarkdown";
import { useLinked } from "../workspaces/linked";
import { useExcerpts, type Excerpt } from "./ConversationSelection";
import "./conversationRecall.css";

type Position = Pick<Excerpt, "id" | "ordinal">;
type Bookmark = Position & { user: boolean; time: string };
const timestamp = /^\d{4}\/\d{2}\/\d{2} \d{2}:\d{2}$/;
type Props = {
  children: ReactNode;
  sessionId: string;
  generation?: number | null;
  remote?: { origin?: string; grant?: string; online: boolean; history?: MobileApi["history"]; search?: MobileApi["searchHistory"]; onError?: (error: unknown) => void };
  anchor?: MessageAnchor;
  navigate?: (route: Route) => void;
};
type Recall = {
  scope: MessageScope;
  bookmarks: Bookmark[];
  previews: Map<string, string>;
  bookmark: (item: Bookmark) => void;
  excerpts: ReturnType<typeof useExcerpts>;
  search?: MessageMatches;
  dismissed: boolean;
};

const Context = createContext<Recall | null>(null);
function validBookmarks(value: unknown): value is Bookmark[] {
  return Array.isArray(value) && value.every(item => item && typeof item.id === "string" && /^[\w-]{1,128}$/.test(item.id)
    && Number.isSafeInteger(item.ordinal) && item.ordinal > 0 && typeof item.user === "boolean"
    && typeof item.time === "string" && (!item.time || timestamp.test(item.time)));
}

export default function ConversationRecall({ sessionId, generation, remote, anchor, navigate, children }: Props) {
  const peer = remote?.origin && remote.grant ? { origin: remote.origin, grant: remote.grant } : undefined;
  const scope = remote && !peer ? undefined : { sessionId, remote: peer };
  const sources = useLinked();
  const identity = scope && JSON.stringify([peer?.origin, peer?.grant, sessionId]);
  const key = remote ? "linked.bookmarks." + identity : `session.${sessionId}.bookmarks`;
  const initial = useMemo(() => readViewPreference<Bookmark[]>(key, [], validBookmarks), [key]);
  const [bookmarks, setBookmarks] = useViewState(key, initial);
  const previews = useMemo(() => new Map<string, string>(), [identity, generation]);
  const body = useRef<HTMLDivElement>(null);
  const focusReader = () => body.current?.querySelector<HTMLElement>(".conversation-scroll")?.focus({ preventScroll: true });
  const bookmark = (item: Bookmark) => {
    const next = bookmarks.some(e => e.id === item.id) ? bookmarks.filter(e => e.id !== item.id)
      : [...bookmarks, item].sort((a, b) => a.ordinal - b.ordinal);
    setBookmarks(next);
    writeViewPreference(key, next);
    if (!next.length && document.activeElement?.classList.contains("recall-bookmarks")) focusReader();
  };
  // Body text stays in this mounted conversation. Missing generation means a
  // replacement page hasn't loaded yet, not that the transcript was rewritten.
  const excerpts = useExcerpts(identity && generation != null ? JSON.stringify([identity, generation]) : undefined);
  const [closed, setClosed] = useState<number>();
  const dismissed = !!anchor?.search && closed === anchor.requestId;
  const search = !dismissed && anchor?.grant === peer?.grant ? anchor?.search : undefined;
  const index = search?.hits.findIndex(hit => hit.id === anchor?.id) ?? -1;
  const available = !!scope && !!navigate && (!remote || remote.online);
  const [moving, setMoving] = useState(false);
  const request = useRef(0);
  const refRequest = useRef(0);
  const refTimer = useRef<number>();
  const refTarget = useRef<{ element: HTMLElement; addedTabIndex: boolean } | null>(null);
  const latestRef = useRef({ scope, available, sources, generation, navigate, remote });
  latestRef.current = { scope, available, sources, generation, navigate, remote };
  const clearRefTarget = () => {
    window.clearTimeout(refTimer.current);
    const current = refTarget.current;
    if (!current) return;
    current.element.classList.remove("is-ref-target");
    if (current.addedTabIndex) current.element.removeAttribute("tabindex");
    refTarget.current = null;
  };
  useLayoutEffect(() => {
    setMoving(false);
    return () => { ++request.current; ++refRequest.current; clearRefTarget(); };
  }, [identity, anchor?.requestId, generation, available, remote?.search]);
  const referenceHandler = useMemo<MessageReferenceHandler | null>(() => {
    if (!scope || generation == null) return null;
    const highlightTarget = (element: HTMLElement) => {
      clearRefTarget();
      const addedTabIndex = !element.hasAttribute("tabindex");
      if (addedTabIndex) element.setAttribute("tabindex", "-1");
      element.classList.add("is-ref-target");
      refTarget.current = { element, addedTabIndex };
      element.scrollIntoView?.({ block: "center" });
      element.focus?.({ preventScroll: true });
      refTimer.current = window.setTimeout(clearRefTarget, 2400);
    };
    const open = (target: MessageReferenceTarget) => {
      const token = ++refRequest.current;
      const current = latestRef.current;
      if (!current.scope || current.generation == null) return;
      if (target.kind === "link") {
        if (!current.available || !current.navigate) {
          showToast("当前会话离线，无法打开消息链接");
          return;
        }
        const resolved = resolveScopedMessageLink(target.url, current.sources, current.scope);
        if (!resolved) {
          showToast("无法打开此消息链接");
          return;
        }
        current.navigate(messageDestination(resolved.scope, resolved.position, undefined, resolved.title));
        return;
      }
      const element = body.current?.querySelector<HTMLElement>(`[data-ordinal="${target.ordinal}"]`);
      if (element) { highlightTarget(element); return; }
      if (!current.available || !current.navigate) {
        showToast("该消息尚未加载，请在重新连接后重试");
        return;
      }
      const expectedScope = current.scope;
      const expectedGeneration = current.generation;
      const read = expectedScope.remote
        ? current.remote?.history?.(expectedScope.sessionId, { before_ordinal: target.ordinal })
        : api.getSessionMessages(expectedScope.sessionId, {
            beforeOrdinal: target.ordinal, limit: 1, includeIntermediates: true,
          });
      if (!read) return showToast("当前设备暂不支持定位此消息");
      void read.then(page => {
        if (refRequest.current !== token) return;
        if (page.generation !== expectedGeneration) {
          showToast("会话已更新，请重试");
          return;
        }
        const hit = page.messages.find(m => m.ordinal === target.ordinal);
        if (!hit) {
          showToast(`未找到第 ${target.ordinal} 条消息`);
          return;
        }
        latestRef.current.navigate?.(messageDestination(expectedScope, { id: hit.id, ordinal: hit.ordinal }));
      }).catch(error => {
        if (refRequest.current !== token) return;
        current.remote?.onError?.(error);
        showToast("无法定位该消息，请稍后重试");
      });
    };
    return {
      openPanel: remote ? undefined : url => {
        window.dispatchEvent(new CustomEvent("ne-panel-open", { detail: { sessionId, url } }));
      },
      canOpenLink: url => !!latestRef.current.scope && latestRef.current.available
        && !!resolveScopedMessageLink(url, latestRef.current.sources, latestRef.current.scope),
      open,
    };
  }, [identity, generation, available, sources]);
  function close() {
    ++request.current;
    setClosed(anchor?.requestId);
    focusReader();
  }
  const canStep = (delta: number) => {
    if (!search || !available || moving || index < 0) return false;
    if (!search.pages) return search.hits.length > 1;
    return delta > 0 ? index + 1 < search.hits.length || search.more : index > 0 || !!search.pages.length;
  };
  async function step(delta: number) {
    if (!search || !available || !canStep(delta)) return;
    const next = index + delta;
    if (!search.pages || (next >= 0 && next < search.hits.length)) {
      const hit = search.hits[(next + search.hits.length) % search.hits.length];
      navigate(messageDestination(scope, hit, search));
      return;
    }
    const edge = search.hits[search.hits.length - 1].ordinal;
    if (!edge) return;
    const pages = delta > 0 ? [...search.pages, edge] : search.pages.slice(0, -1);
    const before = pages[pages.length - 1];
    const current = ++request.current;
    setMoving(true);
    try {
      const result = remote ? await remote.search?.(search.query, sessionId, before)
        : await api.searchHistoryMessages(search.query, sessionId, before);
      if (request.current !== current) return;
      const hits = result?.items.flatMap(row => row.session_id === sessionId && row.id &&
        Number.isSafeInteger(row.ordinal) && row.ordinal && row.ordinal > 0 && (!before || row.ordinal < before)
        ? [{ id: row.id, ordinal: row.ordinal }] : []);
      if (!hits?.length) { showToast("匹配结果已变化，请重新搜索"); return; }
      const hit = delta > 0 ? hits[0] : hits[hits.length - 1];
      navigate(messageDestination(scope, hit, { ...search, pages, hits, more: !!result?.has_more }));
    } catch (e) {
      if (request.current !== current) return;
      remote?.onError?.(e);
      showToast("无法加载更多匹配，请检查连接后重试");
    } finally {
      if (request.current === current) setMoving(false);
    }
  }
  function keys(event: KeyboardEvent) {
    if (!search || event.defaultPrevented || event.nativeEvent.isComposing || event.nativeEvent.keyCode === 229 ||
      event.altKey || (event.target as HTMLElement).closest(".modal-backdrop, .popup-menu, input, textarea")) return;
    if (event.key === "Escape") close();
    else if (event.key === "F3" || (event.metaKey || event.ctrlKey) && event.key.toLowerCase() === "g") {
      step(event.shiftKey ? -1 : 1);
    } else return;
    event.preventDefault();
    event.stopPropagation();
  }
  return <Context.Provider value={scope && generation != null ? {
    scope, bookmarks, previews, bookmark, excerpts, search, dismissed,
  } : null}>
    <MessageReferenceOpen.Provider value={referenceHandler}>
    {search && index >= 0 && <div className="recall-bar recall-results" role="group" aria-label="会话搜索结果" onKeyDown={keys}>
      <Icon name="search" />
      <span className="truncate" title={search.query}>{search.query}</span>
      <span role="status" title={search.more ? search.pages ? "继续向下查找可翻页" : "结果较多，可补充关键词缩小范围" : undefined}>
        {!!search.pages?.length && `第 ${search.pages.length + 1} 页 · `}{index + 1} / {search.hits.length}{search.more ? "+" : ""}
      </span>
      {([-1, 1] as const).map(delta => {
        const label = delta === -1 ? "上一个匹配" : "下一个匹配";
        return <button key={delta} type="button" className="btn small ghost icon-button" aria-label={label}
          title={label + (delta === -1 ? " (Shift+F3)" : " (F3)")} disabled={!canStep(delta)}
          onClick={() => step(delta)}><Icon name={delta === -1 ? "arrowUp" : "arrowDown"} /></button>;
      })}
      <button type="button" className="btn small ghost icon-button" title="关闭搜索结果" aria-label="关闭搜索结果"
        onClick={close}><Icon name="close" /></button>
    </div>}
    <div ref={body} className={excerpts.entries.length ? "conversation-body excerpt-active" : "conversation-body"} onKeyDown={keys}>
      {children}
      {bookmarks.length > 0 && scope && generation != null && <BookmarkMenu key={identity} items={bookmarks} previews={previews}
        remove={bookmark} jump={available ? ({ id, ordinal }) => navigate(messageDestination(scope, { id, ordinal })) : undefined} />}
    </div>
    {excerpts.entries.length > 0 && <ExcerptBar entries={excerpts.entries} clear={() => { excerpts.clear(); focusReader(); }} />}
    </MessageReferenceOpen.Provider>
  </Context.Provider>;
}

function BookmarkMenu({ items, previews, remove, jump }: {
  items: Bookmark[]; previews: Map<string, string>; remove: (item: Bookmark) => void; jump?: (item: Bookmark) => void;
}) {
  const [open, setOpen] = useState(false);
  const trigger = useRef<HTMLButtonElement>(null);
  return <>
    <button type="button" ref={trigger} className="btn ghost small icon-button recall-bookmarks"
      title={`收藏的消息（${items.length}）`} aria-label="收藏的消息" aria-haspopup="menu" aria-expanded={open}
      onClick={() => setOpen(!open)}><Icon name="bookmark" /></button>
    {open && <PopupMenu anchorRef={trigger} className="bookmark-menu" aria-label="收藏的消息" onDismiss={() => setOpen(false)}>
      {items.map(item => <div key={item.id} className="bookmark-row">
        <PopupMenuItem role="menuitem" disabled={!jump} onClick={() => { setOpen(false); jump?.(item); }}>
          <span className="question-index">#{item.ordinal}</span>
          <span className="popup-menu-label" title={item.time}>
            {item.user ? "用户" : "助手"} {previews.get(item.id) || item.time}
          </span>
        </PopupMenuItem>
        <button className="btn small ghost icon-button" type="button" role="menuitem" title="取消收藏"
          aria-label={`取消收藏第 ${item.ordinal} 条消息`} onClick={() => {
            setOpen(false);
            trigger.current?.focus({ preventScroll: true });
            remove(item);
          }}><Icon name="close" /></button>
      </div>)}
    </PopupMenu>}
  </>;
}

export function useMessageMatch(id?: string, highlighted?: boolean) {
  const context = useContext(Context);
  const search = context?.search;
  return { active: highlighted && !context?.dismissed, tools: !!context,
    query: search?.hits.some(hit => hit.id === id) ? search.query : undefined };
}

export function RecallActions({ entry, user, time, onFull }: {
  entry: Excerpt; user: boolean; time: string; onFull?: () => void;
}) {
  const recall = useContext(Context);
  const [open, setOpen] = useState(false);
  const trigger = useRef<HTMLButtonElement>(null);
  const { id, ordinal } = entry;
  const saved = recall?.bookmarks.some(b => b.id === id);
  const previews = saved ? recall?.previews : undefined;
  useLayoutEffect(() => {
    if (!previews) return;
    previews.set(id, entry.text.slice(0, 96).replace(/^[#>*\s]+/, "").replace(/\s+/g, " "));
    return () => { previews.delete(id); };
  }, [previews, id, entry.text]);
  if (!recall) return null;
  const selected = recall.excerpts.entries.some(e => e.id === id);
  const choosing = recall.excerpts.entries.length > 0;
  const label = saved ? "取消收藏消息" : "收藏消息";
  function close() {
    setOpen(false);
    trigger.current?.focus({ preventScroll: true });
  }
  return <>
    <button type="button" className="btn ghost small icon-button message-bookmark" title={label} aria-label={label}
      aria-pressed={saved} onClick={() => recall.bookmark({ id, ordinal, time: timestamp.test(time) ? time : "", user })}>
      <Icon name="bookmark" /></button>
    <button ref={trigger} type="button" className="btn ghost small icon-button" title="更多消息操作" aria-label="更多消息操作"
      aria-haspopup="menu" aria-expanded={open} onClick={() => setOpen(!open)}><Icon name="more" /></button>
    {open && <PopupMenu anchorRef={trigger} aria-label="更多消息操作" onDismiss={() => setOpen(false)}>
      {onFull && <PopupMenuItem role="menuitem" onClick={() => { close(); onFull(); }}>
        <Icon name="maximize" />查看完整消息</PopupMenuItem>}
      <PopupMenuItem role="menuitem" onClick={async () => {
        close();
        const ok = await copyToClipboard(messageLink(recall.scope, entry));
        showToast(ok ? "已复制消息链接，可粘贴到搜索框打开" : "复制失败");
      }}><Icon name="link" />复制消息链接</PopupMenuItem>
      {!choosing && <PopupMenuItem role="menuitem" onClick={() => { close(); recall.excerpts.toggle(entry); }}>
        <Icon name="checkSquare" />加入摘录</PopupMenuItem>}
    </PopupMenu>}
    {choosing && <button type="button" className="btn ghost small icon-button message-select"
      title={selected ? "取消摘录" : "加入摘录"} aria-label={`摘录第 ${ordinal} 条消息`} aria-pressed={selected}
      onClick={() => {
        if (selected && recall.excerpts.entries.length === 1) close();
        recall.excerpts.toggle(entry);
      }}><Icon name={selected ? "check" : "checkSquare"} /></button>}
  </>;
}

function ExcerptBar({ entries, clear }: { entries: Excerpt[]; clear: () => void }) {
  const [preview, setPreview] = useState(false);
  const markdown = () => entries.map(e => `**${e.who}**\n\n${e.text}`).join("\n\n---\n\n");
  async function copy() {
    const ok = await copyToClipboard(markdown());
    showToast(ok ? `已复制 ${entries.length} 条消息` : "复制失败，请在预览中手动复制");
  }
  return <>
    <div className="recall-bar excerpt-bar" role="group" aria-label="对话摘录">
      <span role="status">已摘录 {entries.length} 条</span>
      <button type="button" className="btn small ghost" onClick={clear}>清空</button>
      <button type="button" className="btn small" onClick={() => setPreview(true)}>预览</button>
      <button type="button" className="btn small primary" onClick={copy}><Icon name="copy" />复制摘录</button>
    </div>
    {preview && <Modal wide title="摘录预览" onClose={() => setPreview(false)}>
      <textarea className="excerpt-source" data-dialog-autofocus readOnly aria-label="Markdown 原文" value={markdown()} />
      <DialogActions>
        <button className="btn" onClick={() => setPreview(false)}>继续选择</button>
        <button className="btn primary" onClick={copy}>复制 Markdown</button>
      </DialogActions>
    </Modal>}
  </>;
}
