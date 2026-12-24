import { useRef, useState, type ReactNode } from "react";
import type { useBoard } from "../hooks/useBoard";
import PopupMenu, { PopupMenuItem } from "./PopupMenu";
import Icon from "./Icon";

export function SearchField({ label, placeholder, value, onChange, disabled, dialogAutoFocus }: {
  label: string; placeholder: string; value: string; onChange: (value: string) => void; disabled?: boolean; dialogAutoFocus?: boolean;
}) {
  return <label className="board-search">
    <Icon name="search" />
    <input type="text" className="ws-search" aria-label={label} placeholder={placeholder}
      value={value} disabled={disabled} data-dialog-autofocus={dialogAutoFocus || undefined} onChange={event => onChange(event.target.value)} />
  </label>;
}

type Board = ReturnType<typeof useBoard>;
type Option = { value: string; label: string; icon?: ReactNode };
type Group = { key: string; label: string; options: readonly Option[] };

export function boardCount(shown: number | undefined, total: number | undefined, filtered: boolean) {
  if (shown == null || total == null) return;
  return filtered ? `显示 ${shown} / 共 ${total} 项` : `共 ${total} 项`;
}

function FilterGroup({ group, board }: { group: Group; board: Board }) {
  const [term, setTerm] = useState("");
  const { key, label, options } = group;
  const searchable = options.length > 12;
  const visible = searchable && term ? options.filter(o => o.label.toLocaleLowerCase().includes(term.toLocaleLowerCase())) : options;
  return <div role="group" aria-label={label} className="board-filter-group">
    <div className="popup-menu-heading">{label}</div>
    {searchable && <input className="ws-search" value={term} aria-label={"查找" + label}
      placeholder={"查找" + label} onChange={e => setTerm(e.target.value)} />}
    <div className="board-choices">
      {visible.map(({ value, label, icon }) =>
        <button type="button" key={value} role="menuitemcheckbox" aria-checked={!!board.filters[key]?.includes(value)}
          title={label} onClick={() => board.toggle(key, value)}>{icon}<span className="truncate">{label}</span></button>)}
      {!visible.length && <span className="muted small">暂无匹配项</span>}
    </div>
  </div>;
}

export default function BoardToolbar({ board, searchLabel, placeholder, groups, workspaces = [] }: {
  board: Board; searchLabel: string; placeholder: string; groups: Group[]; workspaces?: Option[];
}) {
  const [menu, setMenu] = useState<"workspace" | "filter" | "sort" | null>(null);
  const workspace = useRef<HTMLButtonElement>(null);
  const filter = useRef<HTMLButtonElement>(null);
  const sort = useRef<HTMLButtonElement>(null);
  const dismiss = () => setMenu(null);
  const { query, setQuery, filters, toggle, current, reverse } = board;
  const descending = !!current.desc !== reverse;
  const devices = filters.workspace ?? [];
  const device = devices.length === 1 && workspaces.find(o => o.value === devices[0]);
  const deviceLabel = device ? device.label : devices.length ? `${devices.length} 个工作区` : "全部工作区";
  const count = groups.reduce((n, g) => n + (filters[g.key]?.length ?? 0), 0);
  const chips = [{ key: "workspace", label: "工作区", options: workspaces }, ...groups].flatMap(g =>
    (filters[g.key] ?? []).map(value => {
      const option = g.options.find(o => o.value === value);
      const label = option?.label ?? g.label + "已不可用";
      return <button type="button" className="board-chip" key={g.key + value}
        title={g.label + " · " + label} aria-label={"移除" + g.label + "筛选 " + label} onClick={() => toggle(g.key, value)}>
        {option?.icon}<span className="truncate">{label}</span><Icon name="close" />
      </button>;
    }));
  return <section className="board-toolbar" aria-label={searchLabel + "与筛选"}>
    <div className="board-tools">
      <div className="board-query">
        <SearchField label={searchLabel} placeholder={placeholder} value={query} onChange={setQuery}/>
        {query && <button className="btn ghost icon-button small" type="button" aria-label="清除搜索" onClick={() => setQuery("")}><Icon name="close"/></button>}
      </div>
      {!!workspaces.length && <button type="button" ref={workspace} className="btn ghost board-tool" aria-label={"工作区：" + deviceLabel}
        title={deviceLabel} aria-haspopup="menu" aria-expanded={menu === "workspace"} onClick={() => setMenu(menu === "workspace" ? null : "workspace")}>
        {(device && device.icon) || <Icon name="desktop"/>}<span className="truncate">{deviceLabel}</span>
      </button>}
      <button type="button" ref={filter} className="btn ghost board-tool" title="筛选" aria-label="筛选" aria-haspopup="menu"
        aria-expanded={menu === "filter"} onClick={() => setMenu(menu === "filter" ? null : "filter")}>
        <Icon name="filter"/><span>筛选</span>{count > 0 && <b>{count}</b>}
      </button>
      <button type="button" ref={sort} className="btn ghost board-tool" aria-label={"排序：" + current.label}
        title={current.label + (descending ? " · 降序" : " · 升序")} aria-haspopup="menu" aria-expanded={menu === "sort"}
        onClick={() => setMenu(menu === "sort" ? null : "sort")}>
        <Icon name="sort"/><span>{current.label} {descending ? "↓" : "↑"}</span>
      </button>
      <div className="settings-seg icon-seg" role="group" aria-label="展示方式">
        {(["cards", "list"] as const).map(mode => {
          const label = mode === "cards" ? "卡片视图" : "列表视图";
          return <button type="button" key={mode} aria-label={label} title={label} className={board.viewMode === mode ? "on" : ""}
            aria-pressed={board.viewMode === mode} onClick={() => board.setViewMode(mode)}><Icon name={mode === "cards" ? "grid" : "list"}/></button>;
        })}
      </div>
    </div>
    {!!chips.length && <div className="board-conditions">
      <div className="board-chips">{chips}</div>
      <button type="button" className="btn ghost small" aria-label="清除筛选" onClick={board.clear}>清除全部</button>
    </div>}
    {menu === "workspace" && <PopupMenu anchorRef={workspace} onDismiss={dismiss} aria-label="工作区">
      <PopupMenuItem role="menuitemcheckbox" selected={!devices.length} onClick={board.clearWorkspace}>全部工作区</PopupMenuItem>
      {workspaces.map(o => <PopupMenuItem key={o.value} role="menuitemcheckbox" selected={devices.includes(o.value)}
        onClick={() => toggle("workspace", o.value)}>{o.icon}<span className="popup-menu-label">{o.label}</span></PopupMenuItem>)}
    </PopupMenu>}
    {menu === "filter" && <PopupMenu anchorRef={filter} onDismiss={dismiss} aria-label="筛选条件" className="board-filters">
      {groups.map(group => <FilterGroup key={group.key} group={group} board={board}/>)}
    </PopupMenu>}
    {menu === "sort" && <PopupMenu anchorRef={sort} onDismiss={dismiss} aria-label="排序">
      {board.sorts.map(o => <PopupMenuItem key={o.value} role="menuitemradio" selected={board.sort === o.value}
        onClick={() => { board.setSort(o.value); dismiss(); sort.current?.focus(); }}>{o.label}</PopupMenuItem>)}
      <div className="popup-menu-divider"/>
      {["升序", "降序"].map((label, i) => <PopupMenuItem role="menuitemradio" key={label} selected={descending === !!i}
        onClick={() => { board.setReverse(!!current.desc !== !!i); dismiss(); sort.current?.focus(); }}>{label}</PopupMenuItem>)}
    </PopupMenu>}
  </section>;
}
