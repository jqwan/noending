import { Fragment, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { DetailLoading } from "../../components/DetailSection";
import Notice from "../../components/Notice";
import type { ConversationMessage, MobileApi } from "../../mobile/contracts";
import { mergeHistory } from "../../mobile/History";
import type { WorkspaceMemory } from "../../mobile/MobileApp";
import type { AgentTool } from "../../types";
import { readingWindow } from "../sessions/readingWindow";
import ConversationNav, { JumpToLatest, rowAtLine, useConversationResize, AT_LATEST_SLACK as slack } from "../sessions/ConversationNav";
import { TurnToggle } from "../sessions/SessionConversationView";
import ConversationRecall from "../sessions/ConversationRecall";
import SessionMessage from "../sessions/SessionMessage";
import { QuoteSelection } from "../sessions/ChatDraft";
import type { Echo } from "../sessions/useChatTurn";
import { agentDisplayLabel } from "../sessions/sessionDisplay";
import type { Destination } from "./clients";

type Props = {
  api: MobileApi; id: string; epoch: number; memory: WorkspaceMemory; online: boolean;
  onError: (error: unknown) => void; agent?: AgentTool;
  chat?: boolean;
  origin?: string;
  navigate?: (route: import("../../app/routes").Route) => void;
  settled?: boolean;
  echoes?: Echo[];
  onHistory?: (messages: ConversationMessage[], rewritten: boolean) => void;
};
type Anchor = Destination["messageAnchor"];


type Move = { kind: "position"; top?: number; height?: number }
  | { kind: "anchor"; seq: number }
  | { kind: "keep"; seq: number; offset: number };
export default function LinkedConversation({
  api, id, epoch, memory, online, origin, navigate, onError, agent, anchor, chat = false, settled, echoes, onHistory,
}: Props & { anchor?: Anchor }) {
  const [saved] = useState(() => memory.readings.get(id));
  const [page, setPage] = useState(saved?.page);
  const [openTurn, setOpenTurn] = useState(saved?.openTurn);
  const [error, setError] = useState("");
  const [missing, setMissing] = useState(false);
  const [working, setWorking] = useState(false);
  const [fresh, setFresh] = useState(false);
  const [latest, setLatest] = useState(saved?.top === undefined);
  const [revealing, setRevealing] = useState<Set<string>>(() => new Set());
  const following = useRef(latest);
  const synced = useRef(false);
  const scroll = useRef<HTMLDivElement>(null);
  useConversationResize(scroll, following, !!page);
  const pending = useRef(false);
  const move = useRef<Move | undefined>({ kind: "position", top: saved?.top });
  const lastAnchor = useRef<Anchor>();
  const serial = useRef(0);
  const grant = memory.grant;

  // A returned page belongs to this device generation, never to a later re-grant.
  useLayoutEffect(() => () => { serial.current++; pending.current = false; }, []);
  function record() {
    const node = scroll.current;
    if (!node || memory.grant !== grant) return;
    const reading = memory.readings.get(id);
    const atBottom = !!page && !newer && node.scrollHeight - node.scrollTop - node.clientHeight <= slack;
    if (atBottom) setFresh(false);
    if (reading) reading.top = atBottom ? undefined : node.scrollTop;
    following.current = atBottom;
    setLatest(atBottom);
  }
  function followReveal() {
    const node = scroll.current;
    if (node && following.current && grant === memory.grant) node.scrollTop = node.scrollHeight;
  }
  useLayoutEffect(() => {
    const node = scroll.current;
    if (!node || !page || grant !== memory.grant) return;
    // Keep a bounded working set in the per-grant memory, never in web storage.
    const cache = memory.readings;
    cache.delete(id);
    while (cache.size >= 6) cache.delete(cache.keys().next().value!);
    cache.set(id, { page, openTurn });
    const adjustment = move.current;
    move.current = undefined;
    if (adjustment?.kind === "position") {
      node.scrollTop = adjustment.top === undefined ? node.scrollHeight :
        adjustment.top + (adjustment.height !== undefined ? node.scrollHeight - adjustment.height : 0);
    } else if (adjustment?.kind === "keep") {
      const target = node.querySelector<HTMLElement>(`[data-seq="${adjustment.seq}"]`);
      if (target) node.scrollTop += target.getBoundingClientRect().top - node.getBoundingClientRect().top - adjustment.offset;
    } else if (adjustment?.kind === "anchor") {
      const target = node.querySelector<HTMLElement>(`[data-seq="${adjustment.seq}"]`);
      target?.scrollIntoView?.({ block: "center" });
      target?.focus({ preventScroll: true });
    }
    record();
  }, [page, openTurn]);
  useLayoutEffect(() => {
    if (chat && echoes?.length) followReveal();
  }, [chat, echoes]);

  async function read(action: "refresh" | "older" | "newer" | "tail") {
    if (!online || memory.grant !== grant) return;
    const seek = !!anchor && lastAnchor.current?.requestId !== anchor.requestId;
    if (pending.current && !seek && action !== "tail") return;
    const token = ++serial.current;
    const valid = () => token === serial.current && memory.grant === grant;
    pending.current = true;
    const last = page?.messages[page.messages.length - 1]?.ordinal ?? 0;
    const older = action === "older" ? page?.next_before_ordinal : undefined;
    // Do not stream the entire transcript after seeking into a long session.
    const checkOnly = !seek && action === "refresh" && page && last < page.tail_ordinal;
    if (action !== "refresh") setWorking(true);
    try {
      const reset = seek || !page || !last || action === "tail";
      const query = seek && anchor.ordinal ? { before_ordinal: anchor.ordinal + 30 }
        : reset ? undefined : older != null ? { before_ordinal: older } : { after_ordinal: checkOnly ? page.tail_ordinal : last };
      let next = await api.history(id, query);
      if (!valid()) return;
      const rewritten = !!page && (next.generation !== page.generation || next.tail_ordinal < last);
      const refresh = synced.current && action === "refresh" && !seek && !rewritten;
      synced.current = true;
      if (checkOnly && !rewritten) {
        if (next.tail_ordinal > page.tail_ordinal) setFresh(true);
        setError("");
        return;
      }
      const found = seek && next.messages.find(m => m.id === anchor.id);
      if ((!reset && rewritten) || (seek && !found)) {
        next = await api.history(id);
        if (!valid()) return;
      }
      setError("");
      if (rewritten && anchor) setMissing(!next.messages.some(m => m.id === anchor.id));
      if (seek) {
        lastAnchor.current = anchor;
        setMissing(!found);
      }
      const node = scroll.current;
      const append = refresh && chat && page && next.tail_ordinal > page.tail_ordinal;
      if (append && !following.current) setFresh(true);
      if (append && following.current && !document.hidden) {
        setRevealing(new Set(next.messages
          .filter(m => m.role === "assistant" && m.ordinal > page.tail_ordinal)
          .map(m => m.id)));
      } else if (reset || rewritten) {
        setRevealing(new Set());
      }
      if (rewritten || next.messages.length) onHistory?.(next.messages, rewritten);
      if (reset || rewritten) {
        setOpenTurn(undefined);
        move.current = found ? { kind: "anchor", seq: found.ordinal } : { kind: "position" };
      } else {
        if (!next.messages.length && older == null && next.tail_ordinal === page.tail_ordinal) return;
        const follow = action === "refresh" && following.current;
        const top = node?.getBoundingClientRect().top ?? 0;
        const pinned = node && !follow ? rowAtLine(node, top) : null;
        const seq = pinned ? Number(pinned.dataset.seq) : undefined;
        const source = older != null ? next : page;
        const window = readingWindow(mergeHistory(page.messages, next.messages), older != null ? "earlier" : "later",
          source.remaining, source.next_before_ordinal, seq);
        if (pinned && seq) move.current = { kind: "keep", seq, offset: pinned.getBoundingClientRect().top - top };
        else if (node && older != null) move.current = { kind: "position", top: node.scrollTop, height: node.scrollHeight };
        else if (node && follow) move.current = { kind: "position" };
        next = { ...next, messages: window.rows, remaining: window.remaining, next_before_ordinal: window.cursor };
      }
      setPage(next);
    } catch (e) {
      if (valid()) { setError(String(e)); onError(e); }
    } finally { if (valid()) { pending.current = false; setWorking(false); } }
  }
  useEffect(() => { if (online) void read("refresh"); }, [epoch, online, anchor?.requestId]);
  const marks = useMemo(() => page?.messages.filter(m => m.role === "user")
    .map(m => ({ ordinal: m.ordinal, preview: m.content.slice(0, 100) })) ?? [], [page]);
  const ordinals = useMemo(() => new Map(page?.messages.map(m => [m.ordinal, m.ordinal])), [page]);
  const newer = !!page && (page.messages[page.messages.length - 1]?.ordinal ?? 0) < page.tail_ordinal;
  // Remote pages already include intermediate prose. Only fold a contiguous
  // run with a following user message or a confirmed end of the active turn.
  const groups = useMemo(() => {
    const rows: { message: ConversationMessage; earlier?: ConversationMessage[]; start?: ConversationMessage }[] = [];
    const all = page?.messages ?? [];
    for (let i = 0; i < all.length; i++) {
      const first = i;
      if (chat && !anchor && all[i].role === "assistant") {
        while (all[i+1]?.role === "assistant" && all[i+1].ordinal === all[i].ordinal + 1) i++;
      }
      const finished = all[i+1]?.role === "user" || (i === all.length - 1 && !newer && settled);
      if (i > first && finished) {
        rows.push({ message: all[i], earlier: all.slice(first, i), start: all[first - 1] });
      } else {
        for (let k = first; k <= i; k++) rows.push({ message: all[k] });
      }
    }
    return rows;
  }, [page, chat, anchor, newer, settled]);
  const renderMessage = (m: ConversationMessage, previousTs?: string | null, animate = false) => <SessionMessage key={m.id}
    ordinal={m.ordinal} previousTs={previousTs} highlighted={anchor?.id === m.id} chat={chat} animate={animate}
    msg={{ id: m.id, agent, sequence: m.ordinal, ts: m.ts, content: m.content, turnFinal: true,
      role: m.role === "user" ? "user" : "assistant",
      who: m.role === "user" ? "用户" : agent ? agentDisplayLabel(agent) : "智能体",
    }} />;
  const timer = useRef<number>();
  useEffect(() => () => window.clearTimeout(timer.current), [online, page, anchor?.requestId]);
  return <>
    {online && error && <Notice>{error} <button className="btn small" onClick={() => void read("refresh")}>重试</button></Notice>}
    {missing && <p className="conversation-missing small muted" role="status">这条历史消息已移除或变更，已显示最新消息。</p>}
    <ConversationRecall sessionId={id} generation={page?.generation} anchor={anchor} navigate={navigate}
      remote={{ origin, grant: memory.grant ?? undefined, online, history: api.history, search: api.searchHistory, onError }}>
      <div ref={scroll} className="conversation-scroll" tabIndex={0} aria-label={chat ? "会话聊天" : "会话历史"} onScroll={() => {
        record();
        window.clearTimeout(timer.current);
        timer.current = window.setTimeout(() => {
          const node = scroll.current;
          if (!node || !online) return;
          if (page?.next_before_ordinal != null && node.scrollTop < 240) void read("older");
          else if (newer && node.scrollHeight - node.scrollTop - node.clientHeight < 240) void read("newer");
        }, 160);
      }}>
        {page?.next_before_ordinal != null && <div className="conversation-more"><button className="btn small ghost"
          disabled={!online || working} onClick={() => void read("older")}>加载更早的消息</button></div>}
        {!page && !error && <DetailLoading>正在读取消息…</DetailLoading>}
        {page && !page.messages.length && (chat
          ? !echoes?.length && <div className="chat-empty muted">发送消息，继续这段对话</div>
          : <div className="empty">还没有同步消息。</div>)}
        {groups.map(({ message, earlier, start }, index) => <Fragment key={message.id}>
          {earlier && <div className="turn-block">
            <TurnToggle turn={{ boundary_ordinal: start?.ordinal ?? 0, boundary_ts: start?.ts ?? null, count: earlier.length }}
              finalTs={message.ts} open={openTurn === message.id}
              onToggle={() => setOpenTurn(openTurn === message.id ? undefined : message.id)} />
            {openTurn === message.id && <div className="turn-body">{earlier.map(m => renderMessage(m, m.ts))}</div>}
          </div>}
          {renderMessage(message, groups[index-1]?.message.ts, chat && revealing.has(message.id))}
        </Fragment>)}
        {chat && !newer && echoes?.map(e => <div className="event is-user chat-pending" key={e.time}>
          <div className="head">已提交 · 等待同步</div><div className="body">{e.text}</div>
        </div>)}
        {newer && <div className="conversation-more"><button className="btn small ghost" disabled={!online || working}
          onClick={() => void read("newer")}>加载更新的消息</button></div>}
      </div>
      {chat && <QuoteSelection scroller={scroll} />}
      {!!marks.length && <ConversationNav reachesTail={!newer} scrollerRef={scroll} marks={marks} ordinalBySeq={ordinals} busyMark={null}
        onJump={seq => scroll.current?.querySelector<HTMLElement>(`[data-seq="${seq}"]`)?.scrollIntoView?.({ block: "center" })} />}
      {(!latest || newer) && <JumpToLatest fresh={fresh}
        disabled={newer && !online} onClick={() => {
          if (newer) void read("tail");
          else if (scroll.current) { scroll.current.scrollTop = scroll.current.scrollHeight; record(); }
        }} />}
    </ConversationRecall>
  </>;
}
