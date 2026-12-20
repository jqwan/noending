import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { DetailLoading, DetailSection } from "../../components/DetailSection";
import Icon from "../../components/Icon";
import Notice from "../../components/Notice";
import type { ConversationMessage, HistoryPage, MobileApi } from "../../mobile/contracts";
import { mergeHistory } from "../../mobile/History";
import type { WorkspaceMemory } from "../../mobile/MobileApp";
import type { AgentTool } from "../../types";
import { ConversationNav } from "../sessions/SessionConversationView";
import SessionMessage from "../sessions/SessionMessage";
import { agentDisplayLabel } from "../sessions/sessionDisplay";
import type { Destination } from "./clients";

type Props = {
  api: MobileApi; id: string; epoch: number; memory: WorkspaceMemory; online: boolean;
  onError: (error: unknown) => void; agent?: AgentTool;
};
type Anchor = Destination["messageAnchor"];
const slack = 24;

function message(m: ConversationMessage, agent?: AgentTool, anchor?: Anchor) {
  return <SessionMessage key={m.id} ordinal={m.ordinal} highlighted={anchor?.id === m.id} msg={{
    sequence: m.ordinal, ts: m.ts, content: m.content, turnFinal: true,
    role: m.role === "user" ? "user" : "assistant",
    who: m.role === "user" ? "用户" : agent ? agentDisplayLabel(agent) : "智能体",
  }} />;
}

export function LinkedRecent({ agent, id, api, onError, epoch, online, open }: Props & { open: () => void }) {
  const [page, setPage] = useState<HistoryPage>();
  const [error, setError] = useState("");
  useEffect(() => {
    if (!online) return;
    let current = true;
    void api.history(id).then(result => {
      if (current) { setPage(result); setError(""); }
    }, e => { if (current) { setError(String(e)); onError(e); } });
    return () => { current = false; };
  }, [epoch, online, api, id, onError]);
  return <DetailSection sectionId="messages" label="最近消息"
    title={<><Icon name="chatLines" /><span>最近消息</span></>}
    actions={page && page.total > 0 && <button className="btn small ghost" onClick={open}>查看全部历史消息（共 {page.total} 条）</button>}>
    {error && <Notice>{error}</Notice>}
    {!page && !error && <DetailLoading>正在读取消息…</DetailLoading>}
    {page?.messages.slice(-5).map(m => message(m, agent))}
    {page && !page.messages.length && <div className="empty">还没有同步消息。</div>}
  </DetailSection>;
}

type Move = { kind: "position"; top?: number; height?: number } | { kind: "anchor"; seq: number };
export default function LinkedConversation({ api, id, epoch, memory, online, onError, agent, anchor }: Props & { anchor?: Anchor }) {
  const [saved] = useState(() => memory.readings.get(id));
  const [page, setPage] = useState(saved?.page);
  const [error, setError] = useState("");
  const [missing, setMissing] = useState(false);
  const [working, setWorking] = useState(false);
  const [latest, setLatest] = useState(true);
  const scroll = useRef<HTMLDivElement>(null);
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
    const atBottom = node.scrollHeight - node.scrollTop - node.clientHeight <= slack;
    if (reading) reading.top = atBottom ? undefined : node.scrollTop;
    setLatest(atBottom);
  }
  useLayoutEffect(() => {
    const node = scroll.current;
    if (!node || !page || grant !== memory.grant) return;
    // Keep a bounded working set in the per-grant memory, never in web storage.
    const cache = memory.readings;
    cache.delete(id);
    while (cache.size >= 6) cache.delete(cache.keys().next().value!);
    cache.set(id, { page });
    const adjustment = move.current;
    move.current = undefined;
    if (adjustment?.kind === "position") {
      node.scrollTop = adjustment.top === undefined ? node.scrollHeight :
        adjustment.top + (adjustment.height !== undefined ? node.scrollHeight - adjustment.height : 0);
    } else if (adjustment?.kind === "anchor") {
      const target = node.querySelector<HTMLElement>(`[data-seq="${adjustment.seq}"]`);
      target?.scrollIntoView?.({ block: "center" });
      target?.focus({ preventScroll: true });
    }
    record();
  }, [page]);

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
      const rewritten = !reset && (next.generation !== page.generation || next.tail_ordinal < last);
      if (checkOnly && !rewritten) { setError(""); return; }
      const found = seek && next.messages.find(m => m.id === anchor.id);
      if (rewritten || (seek && !found)) {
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
      if (reset || rewritten) {
        move.current = found ? { kind: "anchor", seq: found.ordinal } : { kind: "position" };
      } else {
        if (!next.messages.length && older == null && next.tail_ordinal === page.tail_ordinal) return;
        if (node && older != null) move.current = { kind: "position", top: node.scrollTop, height: node.scrollHeight };
        else if (node && action === "refresh" && node.scrollHeight - node.scrollTop - node.clientHeight <= slack)
          move.current = { kind: "position" };
        next = { ...next, messages: mergeHistory(page.messages, next.messages),
          next_before_ordinal: older != null ? next.next_before_ordinal : page.next_before_ordinal };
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
  const timer = useRef<number>();
  useEffect(() => () => window.clearTimeout(timer.current), [online, page, anchor?.requestId]);
  return <>
    {online && error && <Notice>{error} <button className="btn small" onClick={() => void read("refresh")}>重试</button></Notice>}
    {missing && <p className="conversation-missing small muted" role="status">这条历史消息已移除或变更，已显示最新消息。</p>}
    <div className="conversation-body">
      <div ref={scroll} className="conversation-scroll" tabIndex={0} aria-label="会话历史" onScroll={() => {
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
        {page && !page.messages.length && <div className="empty">还没有同步消息。</div>}
        {page?.messages.map(m => message(m, agent, anchor))}
        {newer && <div className="conversation-more"><button className="btn small ghost" disabled={!online || working}
          onClick={() => void read("newer")}>加载更新的消息</button></div>}
      </div>
      {!!marks.length && <ConversationNav scrollerRef={scroll} marks={marks} ordinalBySeq={ordinals} busyMark={null}
        onJump={seq => scroll.current?.querySelector<HTMLElement>(`[data-seq="${seq}"]`)?.scrollIntoView?.({ block: "center" })} />}
      {(!latest || newer) && <button className="btn small conversation-jump" aria-label="跳到最新" title="跳到最新"
        disabled={newer && !online} onClick={() => {
          if (newer) void read("tail");
          else if (scroll.current) { scroll.current.scrollTop = scroll.current.scrollHeight; record(); }
        }}><Icon name="arrowDown" /></button>}
    </div>
  </>;
}
