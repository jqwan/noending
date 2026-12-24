import { useCallback } from "react";
import { booleanPreference, preferenceValues, useViewPreference, useViewState } from "./useViewState";

type Selection = Record<string, string[]>;
type Sort = { value: string; label: string; desc?: boolean };
export const byName = { value: "name", label: "名称" } as const;
export const byRecent = { value: "recent", label: "最近活动", desc: true } as const;

export function useBoard<S extends string>(key: string, sorts: (Sort & { value: S })[], scope = "", initial: Selection = {}) {
  const [query, setQuery] = useViewState(key + ".query", "");
  const [viewMode, setViewMode] = useViewPreference(key + ".viewMode", "cards", preferenceValues("cards", "list"));
  const [sort, choose] = useViewPreference(key + ".sort", sorts[0].value, preferenceValues(...sorts.map(s => s.value)));
  const [reverse, setReverse] = useViewPreference(key + ".reverse", false, booleanPreference);
  const [filters, setFilters] = useViewState<Selection>(key + ".filters." + scope, initial);
  const match = useCallback((group: string, value: string | string[]) => {
    const selected = filters[group];
    return !selected?.length || (Array.isArray(value) ? value.some(v => selected.includes(v)) : selected.includes(value));
  }, [filters]);

  function toggle(group: string, value: string) {
    setFilters(previous => {
      const next = { ...previous };
      const selected = next[group] ?? [];
      const values = selected.includes(value) ? selected.filter(v => v !== value) : [...selected, value];
      if (values.length) next[group] = values;
      else delete next[group];
      if (group === "workspace") {
        delete next.project;
        delete next.owner;
      }
      return next;
    });
  }
  const current = sorts.find(s => s.value === sort) ?? sorts[0];
  return {
    query, setQuery, filters, match, toggle, viewMode, setViewMode, sorts, sort, reverse, current, setReverse,
    setSort(value: string) {
      const choice = sorts.find(s => s.value === value);
      if (choice && choice.value !== sort) { choose(choice.value); setReverse(false); }
    },
    active: !!query.trim() || Object.keys(filters).length > 0,
    clear() { setQuery(""); setFilters({}); },
    clearWorkspace() { setFilters(({ workspace, project, owner, ...rest }) => rest); },
  };
}
