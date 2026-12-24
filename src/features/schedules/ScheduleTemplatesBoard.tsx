import { useBoard, byName } from "../../hooks/useBoard";
import { api } from "../../api";
import type { Route } from "../../app/routes";
import type { ScheduleTemplate } from "../../types";
import { ActionDialog, ReadFailure } from "../../components/ActionDialog";
import BoardToolbar, { boardCount } from "../../components/BoardToolbar";
import BoardLoading from "../../components/BoardLoading";
import EmptyState from "../../components/EmptyState";
import Icon from "../../components/Icon";
import { useResourceRead } from "../../hooks/useResourceRead";
import { useViewScroll } from "../../hooks/useViewState";
import { scheduleTemplates } from "./resources";
import { frequencyLabel, frequencyOptions, ScheduleForm } from "./ScheduleForm";

export default function ScheduleTemplatesBoard({ navigate, creating, onCloseCreate, header }: {
  header?: (count?: string) => React.ReactNode;
  navigate: (route: Route) => void;
  creating: boolean;
  onCloseCreate: () => void;
}) {
  const { value, error, retry } = useResourceRead(scheduleTemplates, "catalog");
  const board = useBoard("schedule-templates", [{ value: "created", label: "创建时间", desc: true }, byName]);
  const { query, sort, viewMode: mode, active: filtered } = board;
  const scroll = useViewScroll("schedule-templates.scroll", !!value);
  const term = query.trim().toLocaleLowerCase();
  const rows = value?.filter(({ id, definition }) =>
    board.match("frequency", definition.frequency?.kind ?? "manual") &&
    (id.toLocaleLowerCase() === term || [definition.name, definition.description, frequencyLabel(definition.frequency),
      definition.frequency?.kind === "custom" ? definition.frequency.rule : ""]
      .some(text => text.toLocaleLowerCase().includes(term))),
  );
  if (sort === "name") rows?.sort((a, b) => a.definition.name.localeCompare(b.definition.name, "zh-Hans"));
  if (board.reverse) rows?.reverse();
  const open = (row: ScheduleTemplate) =>
    navigate({ view: "schedule-template", templateId: row.id, initialTitle: row.definition.name });
  return (
    <>
      {header?.(boardCount(rows?.length, value?.length, filtered))}
      <div className="board-scroll" ref={scroll}>
        <BoardToolbar board={board} searchLabel="搜索指令模板" placeholder="搜索名称、提示词、触发规则或 ID"
          groups={[{ key: "frequency", label: "触发方式", options: [{ value: "manual", label: "手动触发" }, ...frequencyOptions] }]}/>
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
