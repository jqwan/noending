import { api } from "../../api";
import type { Route } from "../../app/routes";
import type { ScheduleTemplate } from "../../types";
import { ActionDialog, ReadFailure } from "../../components/ActionDialog";
import CustomSelect from "../../components/CustomSelect";
import BoardToolbar from "../../components/BoardToolbar";
import BoardLoading from "../../components/BoardLoading";
import EmptyState from "../../components/EmptyState";
import Icon from "../../components/Icon";
import { useResourceRead } from "../../hooks/useResourceRead";
import { preferenceValues, useViewPreference, useViewScroll, useViewState } from "../../hooks/useViewState";
import { scheduleTemplates } from "./resources";
import { frequencyLabel, frequencyOptions, ScheduleForm } from "./ScheduleForm";

type BoardMode = "cards" | "list";

export default function ScheduleTemplatesBoard({ navigate, creating, onCloseCreate }: {
  navigate: (route: Route) => void;
  creating: boolean;
  onCloseCreate: () => void;
}) {
  const { value, error, retry } = useResourceRead(scheduleTemplates, "catalog");
  const [query, setQuery] = useViewState("schedule-templates.query", "");
  const [frequency, setFrequency] = useViewPreference("schedule-templates.frequency", "all",
    (value): value is string => value === "all" || value === "manual" || frequencyOptions.some(option => option.value === value));
  const [sort, setSort] = useViewPreference("schedule-templates.sort", "created", preferenceValues("created", "name"));
  const [mode, setMode] = useViewPreference<BoardMode>("schedule-templates.mode", "cards", preferenceValues("cards", "list"));
  const scroll = useViewScroll("schedule-templates.scroll", !!value);
  const term = query.trim().toLocaleLowerCase();
  const filtered = Boolean(term) || frequency !== "all";
  const rows = value?.filter(({ id, definition }) =>
    (frequency === "all" || (definition.frequency?.kind ?? "manual") === frequency) &&
    (id.toLocaleLowerCase() === term || [definition.name, definition.description, frequencyLabel(definition.frequency),
      definition.frequency?.kind === "custom" ? definition.frequency.rule : ""]
      .some(text => text.toLocaleLowerCase().includes(term))),
  );
  if (sort === "name") rows?.sort((a, b) => a.definition.name.localeCompare(b.definition.name, "zh-Hans"));
  const clearFilters = () => { setQuery(""); setFrequency("all"); };
  const open = (row: ScheduleTemplate) =>
    navigate({ view: "schedule-template", templateId: row.id, initialTitle: row.definition.name });
  return (
    <>
      <div className="board-scroll" ref={scroll}>
        <BoardToolbar searchLabel="搜索指令模板" placeholder="搜索名称、提示词、触发规则或 ID" query={query} onQueryChange={setQuery}>
          <div className="toolbar ws-controls">
            <div className="ws-controls-group">
              <div className="ws-control">
                <span className="muted small">触发方式</span>
                <CustomSelect ariaLabel="触发方式" value={frequency} onChange={setFrequency}
                  options={[{ value: "all", label: "全部方式" }, { value: "manual", label: "手动触发" }, ...frequencyOptions]} />
              </div>
              <div className="ws-control">
                <span className="muted small">排序</span>
                <CustomSelect ariaLabel="排序" value={sort} onChange={value => setSort(value === "name" ? "name" : "created")}
                  options={[{ value: "created", label: "最近创建" }, { value: "name", label: "名称" }]} />
              </div>
              {filtered && <button type="button" className="btn ghost icon-button small" aria-label="清除筛选"
                title="清除筛选" onClick={clearFilters}><Icon name="close" /></button>}
            </div>
            <div className="ws-controls-meta">
              {rows && <span className="muted small">{filtered ? `显示 ${rows.length} / 共 ${value?.length} 项` : `共 ${rows.length} 项`}</span>}
              <div className="settings-seg icon-seg" role="group" aria-label="展示方式">
                <button type="button" className={mode === "cards" ? "on" : ""} aria-pressed={mode === "cards"}
                  aria-label="卡片视图" title="卡片视图" onClick={() => setMode("cards")}><Icon name="grid" /></button>
                <button type="button" className={mode === "list" ? "on" : ""} aria-pressed={mode === "list"}
                  aria-label="列表视图" title="列表视图" onClick={() => setMode("list")}><Icon name="list" /></button>
              </div>
            </div>
          </div>
        </BoardToolbar>
        {error && <ReadFailure message={error} retry={retry} />}
        <BoardLoading loading={!value && !error} viewMode={mode} />
        {rows?.length === 0 && <EmptyState title={filtered ? "没有匹配的指令模板" : "还没有指令模板"} />}
        {!!rows?.length && (
          <section className={mode === "cards" ? "ws-grid board-grid" : "board-list"} aria-label="指令模板列表">
            {rows.map((row) => mode === "cards" ? (
              <article className="ws-card full" key={row.id} onClick={event => {
                if (event.target instanceof Element && !event.target.closest("button")) open(row);
              }}>
                <div className="ws-card-head">
                  <button type="button" className="ws-card-title board-card-open" title={row.definition.name} onClick={() => open(row)}>
                    <Icon name="clock" /><span className="truncate">{row.definition.name}</span>
                  </button>
                </div>
                <div className="ws-card-body"><p className="ws-card-desc" title={row.definition.description}>{row.definition.description}</p></div>
                <div className="ws-card-meta"><span className="schedule-card-frequency truncate" title={frequencyLabel(row.definition.frequency)}>{frequencyLabel(row.definition.frequency)}</span></div>
              </article>
            ) : (
              <article key={row.id} className="board-list-row">
                <button type="button" className="board-row-open" aria-label={row.definition.name} onClick={() => open(row)}>
                  <span className="board-list-title" title={row.definition.name}><Icon name="clock" /><span>{row.definition.name}</span></span>
                  <span className="board-list-meta">
                    <span className="truncate">{frequencyLabel(row.definition.frequency)}</span>
                    <span className="board-list-description" title={row.definition.description}>{row.definition.description}</span>
                  </span>
                </button>
              </article>
            ))}
          </section>
        )}
      </div>
      {creating && <ActionDialog title="新建指令模板" onClose={onCloseCreate}>
        {({ busy, onCancel, run }) => <ScheduleForm busy={busy} onCancel={onCancel} onSave={definition => run(async () => {
          const id = await api.saveScheduleTemplate(null, definition);
          const catalog = scheduleTemplates.get("catalog");
          if (catalog) scheduleTemplates.set("catalog", [{ id, definition }, ...catalog]);
          void scheduleTemplates.refresh("catalog").catch(retry);
        })} />}
      </ActionDialog>}
    </>
  );
}
