import { useEffect, useMemo, useRef, useState } from "react";
import { Modal } from "../components/common";
import AgentToolIcon from "../components/AgentToolIcon";
import Icon from "../components/Icon";
import { sidebarSessions } from "../layout/useSidebarData";
import { DeviceMark, useLinked } from "../features/workspaces/linked";
import { agentDisplayLabel, sessionDisplayTitle } from "../features/sessions/sessionDisplay";
import type { AgentTool } from "../types";
import { removedTargets } from "./removedTargets";
import { conversationId, type ChatRoute } from "./conversationPanes";

type Choice = { route: ChatRoute; title: string; agent: AgentTool; hint?: string; origin?: string };
export default function ConversationPicker({ exclude, recent, close, select, split }: {
  exclude: string[]; recent: string[]; close: () => void; select: (route: ChatRoute) => void; split: boolean;
}) {
  const { value, loading, failed } = sidebarSessions.useValue(true);
  const peers = useLinked();
  const [query, setQuery] = useState("");
  const [index, setIndex] = useState(0);
  const list = useRef<HTMLDivElement>(null);
  const rows = useMemo(() => {
    const all: Choice[] = [];
    const normalized = query.trim().toLocaleLowerCase();
    const priority = new Map(recent.map((key, i) => [key, i]));
    function add(row: Choice) {
      const id = conversationId(row.route);
      if (!id || exclude.includes(id)) return;
      const session = row.route.view === "session" ? row.route.sessionId : row.route.view === "terminal" ? row.route.initialSessionId : row.route.target.id;
      if (!normalized || [session, row.title, row.hint, agentDisplayLabel(row.agent)].some(value =>
        value?.toLocaleLowerCase().includes(normalized))) all.push(row);
    }
    for (const s of value ?? []) {
      if (s.archived_at || removedTargets.sessions.has(s.id)) continue;
      const title = sessionDisplayTitle(s.title);
      add({ route: { view: "session", sessionId: s.id, entry: "conversation", initialTitle: title, initialTool: s.agent },
        title, agent: s.agent, hint: s.cwd ?? undefined });
    }
    for (const peer of peers) {
      if (!peer.memory.grant || peer.state !== "online" || peer.grant !== peer.memory.grant) continue;
      for (const s of peer.sessions) {
        if (s.archived_at) continue;
        const title = sessionDisplayTitle(s.title);
        add({ route: { view: "linked", origin: peer.origin, target: { kind: "session", id: s.id, title, entry: "conversation" } },
          title, agent: s.agent as AgentTool, origin: peer.origin, hint: peer.name });
      }
    }
    const rank = (row: Choice) => priority.get(conversationId(row.route)!) ?? recent.length;
    return all.sort((a,b) => rank(a) - rank(b));
  }, [value, peers, query, exclude, recent]);
  const active = Math.min(index, Math.max(0, rows.length - 1));
  const [count, setCount] = useState(60);
  useEffect(() => {
    list.current?.querySelector<HTMLElement>('[aria-selected="true"]')?.scrollIntoView?.({ block: "nearest" });
  }, [active, query]);
  return <Modal title={split ? "添加分屏" : "切换会话"} onClose={close} variant="search">
    <div className="chat-picker-field">
      <Icon name="search" />
      <input autoFocus aria-label="查找会话" role="combobox" aria-expanded="true" aria-controls="chat-pick-list"
        aria-activedescendant={rows.length ? "chat-pick-" + active : undefined} value={query}
        placeholder="搜索会话、ID、工作目录或设备" onChange={event => {
          setQuery(event.target.value); setIndex(0); setCount(60);
          if (list.current) list.current.scrollTop = 0;
        }}
        onKeyDown={event => {
          if (event.nativeEvent.isComposing || event.keyCode === 229 || !rows.length) return;
          if (event.key === "ArrowDown" || event.key === "ArrowUp") {
            event.preventDefault();
            const next = Math.max(0, Math.min(rows.length - 1, active + (event.key === "ArrowDown" ? 1 : -1)));
            if (next >= count) setCount(count + 60);
            setIndex(next);
          } else if (event.key === "Enter") {
            event.preventDefault();
            select(rows[active].route);
          }
        }} />
    </div>
    <div role="listbox" id="chat-pick-list" aria-label="可选会话" ref={list} className="chat-picker-list"
      onScroll={event => {
        const node = event.currentTarget;
        if (count < rows.length && node.scrollTop + node.clientHeight + 120 >= node.scrollHeight) setCount(count + 60);
      }}>
      {rows.slice(0,count).map((row,i) => <button type="button" id={"chat-pick-" + i} key={conversationId(row.route)}
        role="option" aria-selected={i === active} tabIndex={-1} onClick={() => select(row.route)}>
        <AgentToolIcon agent={row.agent} size={18} />
        <span className="chat-picker-name">
          <span className="truncate">{row.title}</span>
          {!row.origin && row.hint && <span className="truncate small muted" dir="auto">{row.hint}</span>}
        </span>
        {row.origin && <DeviceMark name={row.hint!} origin={row.origin} />}
      </button>)}
      {!rows.length && <p role="status" className="small muted">
        {loading ? "正在读取会话…" : failed ? "无法读取本机会话" : query ? "未找到匹配的会话" : "没有其他可选会话"}
      </p>}
    </div>
  </Modal>;
}
