import { useEffect, useId, useRef, useState } from "react";
import { api } from "../api";
import { Modal, submitsOnEnter } from "./common";
import Icon, { type IconName } from "./Icon";
import Notice from "./Notice";
import EmptyState from "./EmptyState";
import { useLoadingDelay } from "../hooks/useLoadingDelay";
import { formatDateTime, sessionDisplayTitle } from "../features/sessions/sessionDisplay";
import { messageDestination, resolveMessageLink } from "../features/sessions/messageNavigation";
import type { Route } from "../app/routes";
import type { MessageSearchHit, NavigationItem } from "../types";

import { matchesLinked, useLinkedItems, type LinkedItem } from "../features/workspaces/LinkedItems";
import { useLinkedSearch, type LinkedHit } from "../features/workspaces/useLinkedSearch";
import { DeviceMark, useLinked } from "../features/workspaces/linked";

type SearchMode = "objects" | "history" | "mailbox";
type PaletteItem = NavigationItem | MessageSearchHit | LinkedItem | LinkedHit;
type SearchResults = { items: PaletteItem[]; has_more: boolean };

const MODES: Record<SearchMode, { label: string; icon: IconName }> = {
  objects: { label: "对象", icon: "grid" },
  history: { label: "历史消息", icon: "chatLines" },
  mailbox: { label: "信箱", icon: "inbox" },
};
const PLACEHOLDERS: Record<SearchMode, string> = {
  objects: "搜索标题、名称、目录或 ID，或粘贴消息链接…",
  history: "搜索消息正文，或粘贴消息链接…",
  mailbox: "搜索来信正文或来信 ID…",
};

const KINDS: Record<NavigationItem["kind"], { label: string; icon: IconName }> = {
  project: { label: "项目", icon: "project" },
  workstream: { label: "任务", icon: "tasks" },
  session: { label: "会话", icon: "chat" },
  agent_tool: { label: "运行工具", icon: "agent" },
  skill: { label: "技能", icon: "skill" },
  agent: { label: "智能体", icon: "spark" },
  schedule_template: { label: "指令模板", icon: "clock" },
  package: { label: "插件包", icon: "puzzle" },
};

function normalizeMatch(text: string) {
  return text.normalize("NFKD").replace(/\p{M}/gu, "").toLowerCase();
}

function MessageResult({ item, terms }: { item: MessageSearchHit | LinkedHit; terms: Set<string> }) {
  const title = sessionDisplayTitle(item.title);
  return <div className="palette-result-copy">
    <div className="palette-result-meta">
      <span className="palette-ellipsis" title={title}>{title}</span>
      {"peer" in item && <DeviceMark {...item.peer} />}
      {item.timestamp && <time dateTime={item.timestamp}>{formatDateTime(item.timestamp)}</time>}
    </div>
    <div className="palette-snippet">{item.snippet.split(/(「[^「」]+」)/u).map((part, index) => (
      index % 2 === 1 && terms.has(normalizeMatch(part.slice(1, -1))) ? <mark key={index}>{part}</mark> : part
    ))}</div>
  </div>;
}

function destination(item: NavigationItem): Route | null {
  switch (item.kind) {
    case "project": return { view: "project", projectId: item.ref_id, initialTitle: item.title };
    case "workstream": return { view: "workstream", workstreamId: item.ref_id, initialTitle: item.title };
    case "session": return { view: "session", sessionId: item.ref_id, initialTitle: item.title, initialTool: item.agent ?? undefined };
    case "agent_tool": return item.agent ? { view: "agent-tools", agent: item.agent } : null;
    case "agent": return { view: "project", projectId: item.ref_id, initialTitle: item.title, fromAgents: true };
    case "schedule_template": return { view: "schedule-template", templateId: item.ref_id, initialTitle: item.title };
    case "package": return { view: "package", packageId: item.ref_id, initialTitle: item.title };
    case "skill": return { view: "skill", resourceId: item.ref_id, initialTitle: item.title };
  }
}

export default function CommandPalette({ onClose, navigate, session, linkedSession }: {
  onClose: () => void;
  navigate: (r: Route) => void;
  linkedSession?: { id: string; origin: string };
  session?: { id: string; openMail: (messageId: string) => void };
}) {
  const [q, setQ] = useState("");
  const query = q.trim();
  const sessionId = session?.id ?? linkedSession?.id;
  const sources = useLinked();
  // Never forward a pasted locator to local search or to other workspaces.
  const isLink = /^noending:/i.test(query);
  const link = isLink ? resolveMessageLink(query, sources, sessionId, linkedSession?.origin) : undefined;
  const [mode, setMode] = useState<SearchMode>(sessionId ? "history" : "objects");
  const [snapshot, setSnapshot] = useState<{ key: string; result?: SearchResults; failed?: boolean }>({ key: "" });
  const [selected, setSelected] = useState(0);
  const [attempt, setAttempt] = useState(0);
  const [pages, setPages] = useState<number[]>([]);
  const before = pages[pages.length - 1];
  const inputRef = useRef<HTMLInputElement>(null);
  const listRef = useRef<HTMLDivElement>(null);
  const listId = useId();
  const key = JSON.stringify([sessionId, linkedSession?.origin, mode, query, attempt, before]);
  const result = snapshot.key === key ? snapshot.result : undefined;
  const failed = snapshot.key === key && snapshot.failed;
  const waitingForQuery = mode !== "objects" && query === "";
  const remote = useLinkedSearch(!isLink && mode === "history" && !session ? query : "", attempt, linkedSession, before);
  const busy = !isLink && !waitingForQuery && ((!result && !failed && !linkedSession) || remote.pending > 0);
  const showLoading = useLoadingDelay(busy, 300);
  const linked = useLinkedItems();
  const items = result?.items.filter(item => !("kind" in item) || Object.prototype.hasOwnProperty.call(KINDS, item.kind)) ?? [];
  items.push(...remote.items);
  let morePeers = remote.more;
  if (result && mode === "objects") {
    const term = query.trim().toLocaleLowerCase();
    const matches = linked.filter(item => matchesLinked(item, query));
    // The directory lists sessions first. A project name in every session's
    // hint must not crowd the actual project out of the first page.
    const rank = (item: LinkedItem) => {
      if (item.route.target.id === term || item.title.toLocaleLowerCase() === term) return item.kind === "project" ? 0 : 1;
      return item.kind === "project" ? 2 : 3;
    };
    if (term) matches.sort((a, b) => rank(a) - rank(b));
    morePeers = matches.length > 50;
    items.push(...matches.slice(0, 50));
  }
  const modes: SearchMode[] = linkedSession ? ["history"] : sessionId ? ["history", "mailbox"] : ["objects", "history"];
  const title = sessionId ? "搜索当前会话" : "全局搜索";
  const terms = new Set([query, ...(query.match(/[\p{L}\p{N}]+/gu) ?? [])].map(normalizeMatch));
  const changeQuery = (value: string) => { setQ(value); setSelected(0); setPages([]); };
  const last = items[items.length - 1];
  const scoped = !!sessionId && mode === "history" && !isLink;
  const next = scoped && last && !("kind" in last) && (result?.has_more || morePeers)
    && last.ordinal && last.ordinal > 0 && (!before || last.ordinal < before) ? last.ordinal : null;
  const turnPage = (forward: boolean) => {
    if (forward ? !next : !pages.length) return;
    setPages(forward ? [...pages, next!] : pages.slice(0, -1));
    setSelected(0);
    if (listRef.current) listRef.current.scrollTop = 0;
    inputRef.current?.focus();
  };

  useEffect(() => {
    listRef.current?.querySelector<HTMLElement>('[aria-selected="true"]')?.scrollIntoView?.({ block: "nearest" });
  }, [selected, result]);

  useEffect(() => {
    if (isLink || waitingForQuery || linkedSession) return;
    let active = true;
    setSelected(0);
    const timer = setTimeout(() => {
      const request = mode === "mailbox" && sessionId ? api.searchSessionMailbox(sessionId, query)
        : mode === "history" ? before ? api.searchHistoryMessages(query, sessionId, before) : api.searchHistoryMessages(query, sessionId)
        : api.lookupNavigation(query);
      request.then(result => {
        if (active) setSnapshot({ key, result });
      }).catch(() => {
        if (active) setSnapshot({ key, failed: true });
      });
    }, query ? 180 : 0);
    return () => { active = false; clearTimeout(timer); };
  }, [key, query, mode, sessionId, isLink, waitingForQuery, linkedSession, before]);

  const go = (item: PaletteItem | undefined) => {
    if (link) {
      navigate(messageDestination(link.scope, link.position, undefined, link.title));
      onClose();
      return;
    }
    if (!item) return;
    if ("kind" in item) {
      const route = "route" in item ? item.route : destination(item);
      if (!route) return;
      navigate(route);
    } else if (mode === "mailbox") {
      session?.openMail(item.id);
    } else {
      const source = "peer" in item ? sources.find(s => s.origin === item.peer.origin) : undefined;
      if ("peer" in item && (!source?.grant || source.grant !== source.memory.grant)) return;
      const peer = source?.grant ? { origin: source.origin, grant: source.grant } : undefined;
      const hits = items.flatMap(hit => {
        if ("kind" in hit || hit.session_id !== item.session_id) return [];
        if ("peer" in hit) return hit.peer.origin === peer?.origin ? [{ id: hit.id, ordinal: hit.ordinal }] : [];
        return peer ? [] : [{ id: hit.id, ...(hit.ordinal ? { ordinal: hit.ordinal } : {}) }];
      });
      const position = hits.find(hit => hit.id === item.id);
      if (!position) return;
      navigate(messageDestination({ sessionId: item.session_id, remote: peer }, position,
        { query, hits, more: peer ? remote.more : !!result?.has_more,
          ...(scoped && (next || before) ? { pages } : {}) }, sessionDisplayTitle(item.title)));
    }
    onClose();
  };

  return (
    <Modal title={title} onClose={onClose} variant="search">
      <div className="board-search palette-query">
        <Icon name="search" />
        <input
          ref={inputRef}
          className="ws-search"
          type="search"
          data-dialog-autofocus
          role="combobox"
          aria-autocomplete="list"
          aria-controls={listId}
          aria-expanded={!!link || items.length > 0}
          aria-activedescendant={link || items[selected] ? `${listId}-${selected}` : undefined}
          aria-label={title}
          placeholder={PLACEHOLDERS[mode]}
          value={q}
          onChange={(e) => changeQuery(e.target.value)}
          onKeyDown={(e) => {
            if (e.nativeEvent.isComposing || e.nativeEvent.keyCode === 229) return;
            if (scoped && (e.key === "PageDown" || e.key === "PageUp")) {
              e.preventDefault(); turnPage(e.key === "PageDown");
            } else if (e.key === "ArrowDown") { e.preventDefault(); setSelected(s => Math.max(0, Math.min(s + 1, items.length - 1))); }
            else if (e.key === "ArrowUp") { e.preventDefault(); setSelected(s => Math.max(s - 1, 0)); }
            else if (submitsOnEnter(e)) { e.preventDefault(); go(items[selected]); }
          }}
        />
        {q && <button type="button" className="btn ghost icon-button small palette-clear" aria-label="清空搜索" title="清空搜索"
          onClick={() => { changeQuery(""); inputRef.current?.focus(); }}><Icon name="close" /></button>}
      </div>
      <div className="palette-modes">
        <div className="settings-seg" role="group" aria-label="搜索范围">
          {modes.map(value => (
            <button key={value} type="button" className={mode === value ? "on" : ""} aria-pressed={mode === value}
              onClick={() => { setMode(value); setSelected(0); setPages([]); inputRef.current?.focus(); }}>
              <Icon name={MODES[value].icon} />{MODES[value].label}
            </button>
          ))}
        </div>
      </div>
      <div className="palette-results" hidden={waitingForQuery}>
        <div ref={listRef} id={listId} className="palette-list" role="listbox" aria-label="查找结果" aria-busy={busy}>
          {link && <div className="palette-item selected" role="option" id={`${listId}-0`} aria-selected="true"
            onClick={() => go(undefined)}>
            <span className="palette-result-icon"><Icon name="link" /></span>
            <div className="palette-result-copy">
              <div className="palette-result-title">打开第 {link.position.ordinal} 条消息
                {link.name && <DeviceMark name={link.name} origin={link.scope.remote?.origin} />}</div>
              <div className="palette-result-meta"><span className="palette-ellipsis">{link.title || link.scope.sessionId}</span></div>
            </div>
            <Icon name="chevronRight" className="palette-result-arrow" />
          </div>}
          {items.map((item, i) => (
            <div
              key={"kind" in item ? `${item.kind}:${item.ref_id}` : "peer" in item ? JSON.stringify([item.peer.origin, item.id]) : item.id}
              className={`palette-item ${i === selected ? "selected" : ""}`}
              role="option"
              id={`${listId}-${i}`}
              aria-selected={i === selected}
              onMouseEnter={() => setSelected(i)}
              onClick={() => go(item)}
            >
              <span className="palette-result-icon"><Icon name={"kind" in item ? KINDS[item.kind].icon : MODES[mode].icon} /></span>
              {"kind" in item ? <div className="palette-result-copy">
                <div className="palette-result-title">
                  <span className="palette-ellipsis" title={item.title}>{item.title}</span>
                  {"route" in item && <DeviceMark name={item.name} origin={item.route.origin} />}
                  {item.archived && <span className="badge warn">已归档</span>}
                </div>
                <div className="palette-result-meta">
                  <span>{KINDS[item.kind].label}</span>
                  {item.hint && <span className="palette-ellipsis" title={item.hint}>{item.hint}</span>}
                </div>
              </div> : <MessageResult item={item} terms={terms} />}
              <Icon name="chevronRight" className="palette-result-arrow" />
            </div>
          ))}
        </div>
        {busy && <div className="palette-loading" role="status">{showLoading && "正在查找…"}</div>}
        {(failed || remote.failed) && <Notice className="palette-error">{remote.failed ? "部分工作区暂时无法搜索，请检查连接和对端版本。" : "搜索失败。"}<button type="button" className="btn small ghost"
          onClick={() => { setAttempt(a => a + 1); inputRef.current?.focus(); }}>重试</button></Notice>}
        {isLink && !link && <div className="palette-status" role="status"><EmptyState title="无法打开这条消息链接"
          hint={sessionId ? "请确认链接属于当前会话，或在全局搜索中打开。" : "请确认链接完整、工作区在线且授权仍有效。"} /></div>}
        {!isLink && !waitingForQuery && !busy && !failed && !remote.failed && items.length === 0 && <div className="palette-status" role="status"><EmptyState
          title={query ? `没有找到匹配的${MODES[mode].label}` : "暂无可查找的对象"}
          hint={query ? "试试更短的关键词。" : undefined} /></div>}
      </div>
      {(items.length > 0 || before) && <div className="palette-footer">
        <span className="palette-shortcuts"><kbd>↑</kbd><kbd>↓</kbd> 选择 <kbd>Enter</kbd> 打开</span>
        {scoped && (next || before) ? <span className="palette-pages">
          <button type="button" className="btn small icon-button ghost" aria-label="上一页匹配" title="上一页（Page Up）"
            disabled={!pages.length} onClick={() => turnPage(false)}><Icon name="chevronLeft" /></button>
          第 {pages.length + 1} 页
          <button type="button" className="btn small icon-button ghost" aria-label="下一页匹配" title="下一页（Page Down）"
            disabled={!next} onClick={() => turnPage(true)}><Icon name="chevronRight" /></button>
        </span> : (result?.has_more || morePeers) && <span>{mode === "objects" ? "结果较多，请补充名称或目录，也可以输入完整 ID。" : `仅显示前 ${items.length} 条，可补充关键词。`}</span>}
      </div>}
    </Modal>
  );
}
