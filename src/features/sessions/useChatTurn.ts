import { useEffect, useLayoutEffect, useState } from "react";
import { api } from "../../api";
import type { SessionWindowMessage } from "../../types";

const MAX_LIVE_REPLIES = 60;

// The projected last reply is provisional until the tool finishes. Keep the
// same rows mounted as that reply becomes an intermediate one. Fetch only
// missing history on entry or when several messages arrived in one update.
export function useChatTurn(sessionId: string, tail: SessionWindowMessage | undefined, running: boolean, following: boolean, generation: number | null) {
  const [recent, setRecent] = useState<SessionWindowMessage[]>([]);
  const boundary = tail?.turn?.boundary_ordinal;
  useLayoutEffect(() => {
    if (!running || tail?.role !== "assistant") {
      if (following || !tail) setRecent([]);
      return;
    }
    setRecent(current => {
      const retained = boundary === undefined ? [] : current.filter(m => m.ordinal > boundary && m.ordinal < tail.ordinal);
      return [...retained, tail].slice(-MAX_LIVE_REPLIES);
    });
  }, [tail, running, following, boundary]);

  useEffect(() => {
    if (!running || !tail || boundary === undefined) return;
    const start = Math.max(boundary, tail.ordinal - MAX_LIVE_REPLIES);
    if (recent[recent.length - 1]?.id !== tail.id || recent.length === tail.ordinal - start) return;
    let current = true;
    void api.getSessionMessages(sessionId, {
      beforeOrdinal: tail.ordinal, limit: tail.ordinal - start - 1, includeIntermediates: true,
    }).then(page => {
      if (!current || page.generation !== generation) return;
      const rows = page.messages.filter(m => m.ordinal > start && m.ordinal < tail.ordinal && m.role === "assistant");
      if (rows.length === tail.ordinal - start - 1) setRecent([...rows, tail]);
    }).catch(console.error);
    return () => { current = false; };
  }, [sessionId, tail, running, boundary, recent, generation]);

  if (!tail || boundary === undefined || (!running && following)) return [];
  // Keep older replies keyed in the same render that appends the new tail.
  return recent.filter(m => m.ordinal > boundary && m.ordinal < tail.ordinal);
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
