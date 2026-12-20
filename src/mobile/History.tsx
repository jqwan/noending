import { useEffect, useLayoutEffect, useRef, useState, type ReactNode } from "react";
import type { ConversationMessage, HistoryPage, MobileApi } from "./contracts";
import Notice from "../components/Notice";
import EmptyState from "../components/EmptyState";

type Window = { generation: number; messages: ConversationMessage[]; older: number | null; tail: number };
function fromPage(page: HistoryPage): Window {
  return { generation: page.generation, messages: page.messages, older: page.next_before_ordinal, tail: page.tail_ordinal };
}
export function mergeHistory(current: ConversationMessage[], next: ConversationMessage[]) {
  const rows = new Map(current.map(message => [message.ordinal, message]));
  next.forEach(message => rows.set(message.ordinal, message));
  return [...rows.values()].sort((a, b) => a.ordinal - b.ordinal);
}
export function sessionTimeLabel(time?: string | null) {
  if (!time) return "";
  const date = new Date(time);
  if (Number.isNaN(date.getTime())) return "";
  const now = new Date();
  const day = `${date.getMonth() + 1}/${date.getDate()}`;
  if (date.getFullYear() !== now.getFullYear()) return `${date.getFullYear()}/${day}`;
  const clock = `${String(date.getHours()).padStart(2, "0")}:${String(date.getMinutes()).padStart(2, "0")}`;
  return date.getMonth() === now.getMonth() && date.getDate() === now.getDate() ? clock : `${day} ${clock}`;
}

export function dateLabel(time?: string | null) { return time ? new Date(time).toLocaleString() : ""; }

export default function History({ api, id, epoch, onError, online, hidden, renderMessage }: {
  renderMessage?: (message: ConversationMessage) => ReactNode;
  api: MobileApi; id: string; epoch: number; onError: (e: unknown) => void; online: boolean; hidden: boolean;
}) {
  const [windowValue, setWindow] = useState<Window>();
  const [error, setError] = useState("");
  const [loadingOlder, setLoadingOlder] = useState(false);
  const [newCount, setNewCount] = useState(0);
  const current = useRef<Window>();
  const active = useRef(false);
  const busy = useRef(false);
  const dirty = useRef(false);
  const scroller = useRef<HTMLDivElement>(null);
  const adjustment = useRef<{ type: "tail" } | { type: "prepend"; height: number; top: number }>();
  const report = useRef(onError); report.current = onError;
  useEffect(() => { active.current = true; return () => { active.current = false; dirty.current = false; }; }, []);
  // A late response must not measure a hidden list or move its reading position.
  // The visible tab catches up from the last published ordinal.
  function visible() { return active.current && scroller.current && !scroller.current.hidden; }
  function publish(next: Window, mode: "reset" | "append" | "prepend") {
    if (!visible()) return;
    const el = scroller.current;
    if (mode === "reset" || mode === "append" && (!el || el.scrollHeight - el.scrollTop - el.clientHeight < 64)) {
      adjustment.current = { type: "tail" }; setNewCount(0);
    } else if (mode === "prepend" && el) {
      adjustment.current = { type: "prepend", height: el.scrollHeight, top: el.scrollTop };
    } else if (mode === "append") {
      const last = current.current?.messages[current.current.messages.length - 1]?.ordinal ?? 0;
      setNewCount(count => count + next.messages.filter(message => message.ordinal > last).length);
    }
    current.current = next; setWindow(next); setError("");
  }
  useLayoutEffect(() => {
    const el = scroller.current; const move = adjustment.current;
    if (!el || hidden || !online || !move) return;
    if (move.type === "tail") el.scrollTop = el.scrollHeight;
    else el.scrollTop = move.top + Math.max(0, el.scrollHeight - move.height);
    adjustment.current = undefined;
  }, [windowValue, hidden, online]);
  async function refresh() {
    dirty.current = true;
    if (busy.current) return;
    busy.current = true;
    try {
      while (visible() && dirty.current) {
        dirty.current = false;
        let prior = current.current;
        if (!prior || prior.messages.length === 0) {
          publish(fromPage(await api.history(id)), "reset");
          continue;
        }
        // Catch up multiple pages. On generation rollover, reset to a consistent
        // latest window rather than merging rewritten history with the old one.
        let after = prior.messages[prior.messages.length - 1].ordinal;
        for (let pages = 0; pages < 20; pages++) {
          const page = await api.history(id, { after_ordinal: after });
          if (!visible()) break;
          if (page.generation !== prior.generation || page.tail_ordinal < after) {
            publish(fromPage(await api.history(id)), "reset"); break;
          }
          const nextAfter = page.messages[page.messages.length - 1]?.ordinal ?? after;
          prior = { ...prior, tail: page.tail_ordinal, messages: mergeHistory(prior.messages, page.messages) };
          publish(prior, "append");
          if (nextAfter >= page.tail_ordinal || nextAfter <= after) break;
          after = nextAfter;
        }
      }
    } catch (e) { if (active.current) { setError(e instanceof Error ? e.message : "读取历史失败"); report.current(e); } }
    finally { busy.current = false; }
  }
  useEffect(() => { if (online && !hidden) void refresh(); }, [epoch, online, hidden]);
  async function older() {
    const prior = current.current;
    if (!prior || prior.older === null || busy.current || !online) return;
    busy.current = true; setLoadingOlder(true);
    try {
      const page = await api.history(id, { before_ordinal: prior.older });
      if (!visible()) return;
      if (page.generation !== prior.generation) publish(fromPage(await api.history(id)), "reset");
      else publish({ ...prior, messages: mergeHistory(prior.messages, page.messages), older: page.next_before_ordinal }, "prepend");
    } catch (e) { if (active.current) { setError(e instanceof Error ? e.message : "读取历史失败"); report.current(e); } }
    finally {
      busy.current = false;
      if (active.current) { setLoadingOlder(false); if (dirty.current && online) void refresh(); }
    }
  }
  return <div className={renderMessage ? "conversation-scroll" : "mobile-history"} hidden={!online || hidden} ref={scroller} tabIndex={0} aria-label="会话历史" onScroll={() => {
    const el = scroller.current; if (el && !el.hidden && el.scrollHeight - el.scrollTop - el.clientHeight < 64) setNewCount(0);
  }}>
    {error && <Notice>{error}<button className="btn small" onClick={() => void refresh()}>重试</button></Notice>}
    {windowValue?.older != null && <button className="btn mobile-older" disabled={loadingOlder || !online} onClick={() => void older()}>{loadingOlder ? "读取中…" : "更早的消息"}</button>}
    {!windowValue && !error && <p className="muted">正在读取历史…</p>}
    {windowValue && !windowValue.messages.length && <EmptyState title="暂无已摄入的回复" hint="电脑上的新消息摄入后将在这里显示。" />}
    {windowValue?.messages.map(message => renderMessage ? renderMessage(message) : <article key={message.ordinal} className={`mobile-message ${message.role === "user" ? "user-message" : ""}`}>
      <div className="mobile-message-meta"><strong>{message.role === "user" ? "你" : message.role === "assistant" ? "智能体" : message.role}</strong><span>{dateLabel(message.ts)}</span></div>
      <div className="mobile-message-content">{message.content}</div>
    </article>)}
    {newCount > 0 && <button className="btn mobile-jump-latest" onClick={() => { if (scroller.current) scroller.current.scrollTop = scroller.current.scrollHeight; setNewCount(0); }}>查看 {newCount} 条新消息 ↓</button>}
  </div>;
}
