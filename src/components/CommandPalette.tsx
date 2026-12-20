import { useEffect, useId, useRef, useState } from "react";
import { api } from "../api";
import { Modal, submitsOnEnter } from "./common";
import Icon, { type IconName } from "./Icon";
import Notice from "./Notice";
import EmptyState from "./EmptyState";
import { useLoadingDelay } from "../hooks/useLoadingDelay";
import { formatDateTime, sessionDisplayTitle } from "../features/sessions/sessionDisplay";
import type { Route } from "../app/routes";
import type { MessageSearchHit, NavigationItem } from "../types";

import { useRepositoryGroups } from "../features/workspaces/repositories";
import { matchesLinked, useLinkedItems, type LinkedItem } from "../features/workspaces/LinkedItems";
import { DeviceMark } from "../features/workspaces/linked";

type SearchMode = "objects" | "history" | "mailbox";
type PaletteItem = NavigationItem | MessageSearchHit | LinkedItem;
type SearchResults = { items: PaletteItem[]; has_more: boolean };

const MODES: Record<SearchMode, { label: string; icon: IconName }> = {
  objects: { label: "对象", icon: "grid" },
  history: { label: "历史消息", icon: "chatLines" },
  mailbox: { label: "信箱", icon: "inbox" },
};
const PLACEHOLDERS: Record<SearchMode, string> = {
  objects: "搜索标题、名称、目录或 ID…",
  history: "搜索消息正文…",
  mailbox: "搜索来信正文或来信 ID…",
};
let nextMessageJump = 0;

const KINDS: Record<NavigationItem["kind"], { label: string; icon: IconName }> = {
  project: { label: "项目", icon: "project" },
  workstream: { label: "任务", icon: "tasks" },
  session: { label: "会话", icon: "chat" },
  agent_tool: { label: "运行工具", icon: "agent" },
  skill: { label: "技能", icon: "skill" },
  agent: { label: "智能体", icon: "spark" },
  team: { label: "团队", icon: "team" },
  schedule_template: { label: "指令模板", icon: "clock" },
  package: { label: "插件包", icon: "puzzle" },
};

function normalizeMatch(text: string) {
  return text.normalize("NFKD").replace(/\p{M}/gu, "").toLowerCase();
}

function MessageResult({ item, terms }: { item: MessageSearchHit; terms: Set<string> }) {
  const title = sessionDisplayTitle(item.title);
  return <div className="palette-result-copy">
    <div className="palette-result-meta">
      <span className="palette-ellipsis" title={title}>{title}</span>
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
    case "agent": return { view: "project", projectId: item.ref_id, initialTitle: item.title, entry: "agent", fromAgents: true };
    case "team": return { view: "team", teamId: item.ref_id, initialTitle: item.title };
    case "schedule_template": return { view: "schedule-template", templateId: item.ref_id, initialTitle: item.title };
    case "package": return { view: "package", packageId: item.ref_id, initialTitle: item.title };
    case "skill": return { view: "skill", resourceId: item.ref_id, initialTitle: item.title };
  }
}

export default function CommandPalette({ onClose, navigate, session }: {
  onClose: () => void;
  navigate: (r: Route) => void;
  session?: { id: string; openMail: (messageId: string) => void };
}) {
  const [q, setQ] = useState("");
  const query = q.trim();
  const sessionId = session?.id;
  const [mode, setMode] = useState<SearchMode>(sessionId ? "history" : "objects");
  const [snapshot, setSnapshot] = useState<{ key: string; result?: SearchResults; failed?: boolean }>({ key: "" });
  const [selected, setSelected] = useState(0);
  const [attempt, setAttempt] = useState(0);
  const inputRef = useRef<HTMLInputElement>(null);
  const listRef = useRef<HTMLDivElement>(null);
  const listId = useId();
  const key = JSON.stringify([sessionId, mode, query, attempt]);
  const result = snapshot.key === key ? snapshot.result : undefined;
  const failed = snapshot.key === key && snapshot.failed;
  const waitingForQuery = mode !== "objects" && query === "";
  const busy = !waitingForQuery && !result && !failed;
  const showLoading = useLoadingDelay(busy, 300);
  const linked = useLinkedItems();
  const repositories = useRepositoryGroups(mode === "objects");
  const items = result?.items.filter(item => !("kind" in item) || Object.prototype.hasOwnProperty.call(KINDS, item.kind)) ?? [];
  let morePeers = false;
  if (result && mode === "objects") {
    const term = query.trim().toLocaleLowerCase();
    const matches = linked.filter(item => matchesLinked(item, query, repositories));
    // The directory lists sessions first. A project name in every session's
    // hint must not crowd the actual project out of the first page.
    const rank = (item: LinkedItem) => {
      if (item.route.target.id === term || item.title.toLocaleLowerCase() === term) return item.kind === "project" ? 0 : 1;
      return item.kind === "project" ? 2 : 3;
    };
    if (term) matches.sort((a, b) => rank(a) - rank(b));
    morePeers = matches.length > 50;
    const peers = matches.slice(0, 50);
    // A query using a remote project alias can also open its local counterpart.
    const seen = new Set(items.flatMap(item => "kind" in item && item.kind === "project" ? [item.ref_id] : []));
    for (const peer of peers) {
      items.push(peer);
      if (peer.kind !== "project" || !term) continue;
      const group = repositories.index.get(peer.ref_id);
      if (!group || !peer.title.toLocaleLowerCase().includes(term)) continue;
      for (const member of group.members) if (!member.origin && !seen.has(member.id)) {
        items.push({ kind: "project", ref_id: member.id, title: member.name, hint: "本机", archived: false, agent: null });
        seen.add(member.id);
      }
    }
  }
  const modes: SearchMode[] = sessionId ? ["history", "mailbox"] : ["objects", "history"];
  const title = sessionId ? "搜索当前会话" : "全局搜索";
  const terms = new Set([query, ...(query.match(/[\p{L}\p{N}]+/gu) ?? [])].map(normalizeMatch));
  const changeQuery = (value: string) => { setQ(value); setSelected(0); };

  useEffect(() => {
    listRef.current?.querySelector<HTMLElement>('[aria-selected="true"]')?.scrollIntoView?.({ block: "nearest" });
  }, [selected, result]);

  useEffect(() => {
    if (waitingForQuery) return;
    let active = true;
    setSelected(0);
    const timer = setTimeout(() => {
      const request = mode === "mailbox" && sessionId ? api.searchSessionMailbox(sessionId, query)
        : mode === "history" ? api.searchHistoryMessages(query, sessionId)
        : api.lookupNavigation(query);
      request.then(result => {
        if (active) setSnapshot({ key, result });
      }).catch(() => {
        if (active) setSnapshot({ key, failed: true });
      });
    }, query ? 180 : 0);
    return () => { active = false; clearTimeout(timer); };
  }, [key, query, mode, sessionId, waitingForQuery]);

  const go = (item: PaletteItem | undefined) => {
    if (!item) return;
    if ("kind" in item) {
      const route = "route" in item ? item.route : destination(item);
      if (!route) return;
      navigate(route);
    } else if (mode === "mailbox") {
      session?.openMail(item.id);
    } else {
      navigate({ view: "session", entry: "conversation", sessionId: item.session_id,
        messageAnchor: { id: item.id, requestId: ++nextMessageJump }, initialTitle: sessionDisplayTitle(item.title) });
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
          aria-expanded={items.length > 0}
          aria-activedescendant={items[selected] ? `${listId}-${selected}` : undefined}
          aria-label={title}
          placeholder={PLACEHOLDERS[mode]}
          value={q}
          onChange={(e) => changeQuery(e.target.value)}
          onKeyDown={(e) => {
            if (e.nativeEvent.isComposing || e.nativeEvent.keyCode === 229) return;
            if (e.key === "ArrowDown") { e.preventDefault(); setSelected(s => Math.max(0, Math.min(s + 1, items.length - 1))); }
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
              onClick={() => { setMode(value); setSelected(0); inputRef.current?.focus(); }}>
              <Icon name={MODES[value].icon} />{MODES[value].label}
            </button>
          ))}
        </div>
      </div>
      <div className="palette-results" hidden={waitingForQuery}>
        <div ref={listRef} id={listId} className="palette-list" role="listbox" aria-label="查找结果" aria-busy={busy}>
          {items.map((item, i) => (
            <div
              key={"kind" in item ? `${item.kind}:${item.ref_id}` : item.id}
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
        {failed && <Notice className="palette-error">搜索失败。<button type="button" className="btn small ghost"
          onClick={() => { setAttempt(a => a + 1); inputRef.current?.focus(); }}>重试</button></Notice>}
        {result && items.length === 0 && <div className="palette-status" role="status"><EmptyState
          title={query ? `没有找到匹配的${MODES[mode].label}` : "暂无可查找的对象"}
          hint={query ? "试试更短的关键词。" : undefined} /></div>}
      </div>
      {items.length > 0 && <div className="palette-footer">
        <span className="palette-shortcuts"><kbd>↑</kbd><kbd>↓</kbd> 选择 <kbd>Enter</kbd> 打开</span>
        {(result?.has_more || morePeers) && <span>{mode === "objects" ? "结果较多，请补充名称或目录，也可以输入完整 ID。" : `仅显示前 ${items.length} 条，可补充关键词。`}</span>}
      </div>}
    </Modal>
  );
}
