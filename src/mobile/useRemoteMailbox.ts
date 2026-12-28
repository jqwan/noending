import { useState } from "react";
import type { MailFilter } from "../features/sessions/mailboxOrigin";
import type { Letter, MobileApi } from "./contracts";
import { useRead } from "./hooks";

// Rebuild the visible pages on invalidation so new arrivals cannot leave
// gaps. A cursor belongs to one recipient and one filter only.
export function useRemoteMailbox(api: MobileApi, id: string, epoch: number, onError: (error: unknown) => void) {
  const [filter, select] = useState<MailFilter>("all");
  const [depth, setDepth] = useState(1);
  const { data, error } = useRead(async () => {
    const items = new Map<string, Letter>();
    let page = filter === "all" ? await api.mailbox(id) : await api.mailbox(id, undefined, filter);
    const { total, unread } = page;
    for (let n = 1; ; n++) {
      for (const letter of page.items) items.set(letter.id, letter);
      if (n >= depth || page.next_cursor == null) break;
      page = filter === "all" ? await api.mailbox(id, page.next_cursor) : await api.mailbox(id, page.next_cursor, filter);
    }
    return { items: [...items.values()], total: total ?? items.size, unread, next_cursor: page.next_cursor, depth, filter, id };
  }, JSON.stringify([id, epoch, filter, depth]), onError);
  const page = data?.id === id && data.filter === filter ? data : undefined;
  return {
    page, error, filter, loading: !error && page?.depth !== depth,
    setFilter: (next: MailFilter) => { select(next); setDepth(1); },
    more: () => setDepth(n => n + 1),
  };
}
