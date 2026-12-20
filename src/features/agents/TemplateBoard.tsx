import { useState } from "react";
import { api } from "../../api";
import type { Route, TemplateTab } from "../../app/routes";
import BoardLoading from "../../components/BoardLoading";
import CustomSelect from "../../components/CustomSelect";
import BoardToolbar from "../../components/BoardToolbar";
import EmptyState from "../../components/EmptyState";
import Icon from "../../components/Icon";
import { useViewPreference, useViewScroll, useViewState } from "../../hooks/useViewState";
import PageHeader from "../../layout/PageHeader";
import ScheduleTemplatesBoard from "../schedules/ScheduleTemplatesBoard";
import { ReadFailure, ActionDialog } from "../../components/ActionDialog";
import { useResourceRead } from "../../hooks/useResourceRead";
import AgentTemplateForm from "../agents/AgentTemplateForm";
import { agentDocuments, agentTemplateCatalog, changeAgentTemplateCatalog } from "../agents/agentTemplates";

type BoardEntry = { id: string; name: string; description: string; meta?: string; category: string; search: string[]; route: Route };
type BoardMode = "cards" | "list";

const documentFilters = [
  { value: "all", label: "全部" }, { value: "written", label: "已填写" }, { value: "blank", label: "未填写" },
];


export default function TemplateBoard({ tab, navigate }: {tab: TemplateTab; navigate: (route: Route) => void}) {
  const [creating,setCreating] = useState(false);
  const agents = tab === "agent-templates";
  const label = agents ? "智能体模板" : "指令模板";
  const close = () => setCreating(false);
  return <div className="main board-page">
    <PageHeader title={label} icon={<Icon name={agents ? "spark" : "clock"}/>} actions={
      <button className="btn ghost icon-button" aria-label={"新建"+label} title={"新建"+label}
        onClick={() => setCreating(true)}><Icon name="plus"/></button>}/>
    {agents ? <AgentTemplatesBoard navigate={navigate}/> :
      <ScheduleTemplatesBoard navigate={navigate} creating={creating} onCloseCreate={close}/>}
    {creating && agents && <ActionDialog wide title="新建智能体模板" onClose={close}>
      {({ busy, onCancel, run }) => <AgentTemplateForm busy={busy} onCancel={onCancel} onSave={input => void run(async () => {
        const template = await api.saveAgentTemplate(input);
        changeAgentTemplateCatalog(template.id, template);
        navigate({ view: "agent-template", templateId: template.id, initialTitle: template.name });
      })}/>}
    </ActionDialog>}
  </div>;
}

function AgentTemplatesBoard({ navigate }: { navigate: (route: Route) => void }) {
  const { value, error, retry } = useResourceRead(agentTemplateCatalog, "catalog");
  const entries = value?.templates.map((template): BoardEntry => {
    const documents = agentDocuments.filter(({ file }) => template.documents[file] != null);
    const specialty = template.documents.specialty?.trim() ?? "";
    return {
      id: template.id, name: template.name, description: specialty || documents.map(({ filename }) => filename).join(" · "),
      meta: `${documents.length} 份文档`, category: documents.length ? "written" : "blank",
      search: [template.name, specialty, ...documents.map(({ filename }) => filename)],
      route: { view: "agent-template", templateId: template.id, initialTitle: template.name },
    };
  });
  const key = "agent-templates";
  const [query, setQuery] = useViewState(`${key}.query`, "");
  const [mode, setMode] = useViewPreference<BoardMode>(`${key}.mode`, "cards", (value): value is BoardMode => value === "cards" || value === "list");
  const scrollRef = useViewScroll(`${key}.scroll`, entries !== undefined);
  const [category, setCategory] = useViewPreference(`${key}.category`, "all",
    (value): value is string => documentFilters.some(option => option.value === value));
  const term = query.trim().toLocaleLowerCase();
  const filtered = Boolean(term) || category !== "all";
  const rows = entries?.filter(entry => (category === "all" || entry.category === category)
    && (entry.id.toLocaleLowerCase() === term || entry.search.some(value => value.toLocaleLowerCase().includes(term))));
  return <div className="board-scroll" ref={scrollRef}>
    <BoardToolbar searchLabel="搜索智能体模板" placeholder="搜索智能体模板…（名称、专长、文件名或 ID）" query={query} onQueryChange={setQuery}>
      <div className="toolbar ws-controls">
        <div className="ws-controls-group">
          <div className="ws-control">
            <span className="muted small">档案文档</span>
            <CustomSelect ariaLabel="档案文档" value={category} onChange={setCategory} options={documentFilters} />
          </div>
          {(query || category !== "all") && <button type="button" className="btn ghost icon-button small" aria-label="清除筛选" title="清除筛选"
            onClick={() => { setQuery(""); setCategory("all"); }}><Icon name="close" /></button>}
        </div>
        <div className="ws-controls-meta">
          {rows && <span className="muted small">{filtered ? `显示 ${rows.length} / 共 ${entries?.length} 项` : `共 ${rows.length} 项`}</span>}
          <div className="settings-seg icon-seg" role="group" aria-label="展示方式">
            <button type="button" className={mode === "cards" ? "on" : ""} aria-pressed={mode === "cards"} aria-label="卡片视图" title="卡片视图"
              onClick={() => setMode("cards")}><Icon name="grid" /></button>
            <button type="button" className={mode === "list" ? "on" : ""} aria-pressed={mode === "list"} aria-label="列表视图" title="列表视图"
              onClick={() => setMode("list")}><Icon name="list" /></button>
          </div>
        </div>
      </div>
    </BoardToolbar>
    {error && <ReadFailure message={`读取智能体模板失败。${error}`} retry={retry} />}
    {!!value?.unreadable_templates.length && <p role="alert">模板读取失败 {value.unreadable_templates.join("、")}</p>}
    <BoardLoading loading={entries === undefined && !error} viewMode={mode} />
    {rows?.length === 0 && <EmptyState title={filtered ? "没有匹配的智能体模板" : "还没有智能体模板。"} />}
    {!!rows?.length && <section key={mode} className={mode === "cards" ? "ws-grid board-grid" : "board-list"} aria-label="智能体模板列表">
      {rows.map(entry => mode === "cards"
        ? <article key={entry.id} className="ws-card full" onClick={event => {
          if (event.target instanceof Element && !event.target.closest("button, a")) navigate(entry.route);
        }}>
          <div className="ws-card-head"><button type="button" className="ws-card-title board-card-open" title={entry.name}
            onClick={() => navigate(entry.route)}><Icon name="spark" /><span className="truncate">{entry.name}</span></button></div>
          <div className="ws-card-body">{entry.description && <p className="ws-card-desc" title={entry.description}>{entry.description}</p>}</div>
          <div className="ws-card-meta"><span className="muted small">{entry.meta}</span></div>
        </article>
        : <article key={entry.id} className="board-list-row">
          <button type="button" className="board-row-open" aria-label={entry.name} onClick={() => navigate(entry.route)}>
            <span className="board-list-title" title={entry.name}><Icon name="spark" /><span>{entry.name}</span></span>
            <span className="board-list-meta">
              {entry.meta && <span>{entry.meta}</span>}
              {entry.description && <span className="board-list-description" title={entry.description}>{entry.description}</span>}
            </span>
          </button>
        </article>)}
    </section>}
  </div>;
}
