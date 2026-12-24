import { useEffect, useLayoutEffect, useMemo, useState } from "react";
import { api } from "../../api";
import type { SessionWindowMessage } from "../../types";

const MAX_LIVE_REPLIES = 60;

type LiveWindow = { generation: number | null; rows: SessionWindowMessage[] };

// A tail's turn summary is valid only while that message closes the turn.
// Cache the actual replies, never the provisional fold attached to each tail.
export function useChatTurn(sessionId: string, tail: SessionWindowMessage | undefined, running: boolean, following: boolean, generation: number | null) {
  const [recent, setRecent] = useState<LiveWindow>();
  const boundary = tail?.turn?.boundary_ordinal;
  useLayoutEffect(() => {
    if (!running || tail?.role !== "assistant") {
      if (following || !tail) setRecent(undefined);
      return;
    }
    setRecent(current => {
      const retained = boundary === undefined || current?.generation !== generation ? []
        : current.rows.filter(m => m.ordinal > boundary && m.ordinal < tail.ordinal);
      const plain = { ...tail, turn: undefined, turn_final: false };
      return { generation, rows: [...retained, plain].slice(-MAX_LIVE_REPLIES) };
    });
  }, [tail, running, following, boundary, generation]);

  useEffect(() => {
    if (!running || !tail || boundary === undefined || recent?.generation !== generation) return;
    const start = Math.max(boundary, tail.ordinal - MAX_LIVE_REPLIES);
    const rows = recent.rows;
    if (rows[rows.length - 1]?.id !== tail.id || rows.length === tail.ordinal - start) return;
    let current = true;
    // The backend includes beforeOrdinal itself. The newest row is already here.
    void api.getSessionMessages(sessionId, {
      beforeOrdinal: tail.ordinal - 1, limit: tail.ordinal - start - 1, includeIntermediates: true,
    }).then(page => {
      if (!current || page.generation !== generation) return;
      const previous = page.messages;
      if (previous.length !== tail.ordinal - start - 1 ||
          !previous.every((m, i) => m.ordinal === start + i + 1 && m.role === "assistant")) return;
      setRecent({ generation, rows: [...previous, rows[rows.length - 1]] });
    }).catch(console.error);
    return () => { current = false; };
  }, [sessionId, tail, running, boundary, recent, generation]);

  return useMemo(() => {
    if (!tail?.turn || recent?.generation !== generation || (!running && following)) return [];
    const { boundary_ordinal: start } = tail.turn;
    const rows = recent.rows.filter(m => m.ordinal > start && m.ordinal < tail.ordinal);
    if (!rows.length) return [];
    // For a very long turn only the portion BEFORE the inline window folds.
    // Never offer a second way to open replies that are already on screen.
    const hidden = rows[0].ordinal - start - 1;
    if (hidden > 0) rows[0] = { ...rows[0], turn: { ...tail.turn, count: hidden } };
    return rows;
  }, [tail, generation, running, following, recent]);
}

export type Echo = { text: string; after: number; time: number };

// Match only subsequent user records and consume duplicates one at a time.
export function reconcileEchoes(pending: Echo[], messages: readonly { role: string; ordinal: number; content: string }[]) {
  if (!pending.length) return pending;
  const remaining = pending.slice();
  for (const m of messages) {
    if (m.role !== "user") continue;
    const index = remaining.findIndex(p => m.ordinal > p.after && p.text.trim() === m.content.trim());
    if (index >= 0) {
      remaining.splice(index, 1);
      // Overlapping tail refreshes must not consume the same record twice.
      for (let i = index; i < remaining.length; i++) {
        if (remaining[i].after < m.ordinal && remaining[i].text.trim() === m.content.trim()) {
          remaining[i] = { ...remaining[i], after: m.ordinal };
        }
      }
    }
  }
  return remaining;
}
