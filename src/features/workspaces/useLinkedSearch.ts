import { useEffect, useRef, useState } from "react";
import { MobileError } from "../../mobile/contracts";
import type { MessageSearchHit } from "../../types";
import { useLinked } from "./linked";

export type LinkedHit = MessageSearchHit & { peer: { origin: string; name: string }; ordinal: number };
type Results = { key: string; items: LinkedHit[]; pending: number; more: boolean; failed: boolean };

// Keep an unrelated directory refresh from restarting an in-flight search.
// A changed grant removes the previous hits synchronously, even on a slow link.
export function useLinkedSearch(query: string, attempt: number, session?: { origin: string; id: string }, before?: number) {
  const links = useLinked();
  const sources = links.filter(s => (!session || session.origin === s.origin)
    && s.grant && s.state === "online" && s.access?.history_search);
  const current = useRef(sources);
  current.current = sources;
  const key = JSON.stringify([query, attempt, session?.id, before, sources.map(s => [s.origin, s.grant])]);
  const [state, setState] = useState<Results>();
  const id = session?.id;
  useEffect(() => {
    if (!query || !current.current.length) return;
    let active = true;
    const timer = setTimeout(() => {
      const targets = current.current;
      setState({ key, items: [], pending: targets.length, more: false, failed: false });
      for (const source of targets) void (async () => {
        const { name, origin, grant } = source;
        try {
          const api = source.api.forDevice?.(grant!);
          if (!api?.searchHistory) throw Error();
          const result = await api.searchHistory(query, id, before);
          const hits = result.items.filter(hit => (!id || hit.session_id === id) && typeof hit.snippet === "string"
            && (!before || hit.ordinal < before)
            && typeof hit.id === "string" && typeof hit.session_id === "string" && Number.isSafeInteger(hit.ordinal))
            .map(({ id, ordinal, timestamp, session_id, snippet, title }) =>
              ({ id, ordinal, timestamp, session_id, snippet, title, peer: { name, origin } }));
          if (active) setState(s => s?.key === key ? { ...s, pending: s.pending - 1,
            items: s.items.concat(hits), more: s.more || result.has_more } : s);
        } catch (error) {
          if (!active) return;
          if (error instanceof MobileError && [401, 403].includes(error.status)) source.onGrantChange?.(grant);
          setState(s => s?.key === key ? { ...s, pending: s.pending - 1, failed: true } : s);
        }
      })();
    }, 250);
    return () => { active = false; clearTimeout(timer); };
  }, [key, query, id, before]);
  if (state?.key === key) return state;
  return { items: [], pending: query ? sources.length : 0, more: false, failed: !!query && !!session && !sources.length };
}
