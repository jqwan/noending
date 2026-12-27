import { createContext, useContext, useLayoutEffect, useState, type ReactNode } from "react";

export type Excerpt = { id: string; ordinal: number; who: string; text: string };
type Selection = { scope: string; entries: Excerpt[] };
const useSelection = () => useState<Selection>();
const Context = createContext<ReturnType<typeof useSelection> | null>(null);

// The local router remounts the reader for each search result. Keep just this
// session's in-progress selection alive over those jumps, outside route state.
export function ConversationSelection({ children }: { children: ReactNode }) {
  return <Context.Provider value={useSelection()}>{children}</Context.Provider>;
}

export function useExcerpts(scope?: string) {
  const own = useSelection();
  const [selection, update] = useContext(Context) ?? own;
  useLayoutEffect(() => {
    if (scope && selection && selection.scope !== scope) update(undefined);
  }, [scope, selection, update]);
  const entries = selection && selection.scope === scope ? selection.entries : [];
  const toggle = (entry: Excerpt) => {
    if (!scope) return;
    const items = entries.some(e => e.id === entry.id) ? entries.filter(e => e.id !== entry.id)
      : [...entries, entry].sort((a, b) => a.ordinal - b.ordinal);
    update(items.length ? { scope, entries: items } : undefined);
  };
  return { entries, toggle, clear: () => update(undefined) };
}
