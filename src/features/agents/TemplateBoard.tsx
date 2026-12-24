import { useBoard, byName } from "../../hooks/useBoard";
import { useState } from "react";
import { api } from "../../api";
import type { Route, TemplateTab } from "../../app/routes";
import BoardLoading from "../../components/BoardLoading";
import BoardToolbar, { boardCount } from "../../components/BoardToolbar";
import EmptyState from "../../components/EmptyState";
import Icon from "../../components/Icon";
import { useViewScroll } from "../../hooks/useViewState";
import PageHeader from "../../layout/PageHeader";
import ScheduleTemplatesBoard from "../schedules/ScheduleTemplatesBoard";
import { ReadFailure, ActionDialog } from "../../components/ActionDialog";
import { useResourceRead } from "../../hooks/useResourceRead";
import AgentTemplateForm from "../agents/AgentTemplateForm";
import { agentTemplateCatalog, changeAgentTemplateCatalog } from "../agents/agentTemplates";
import IdeasBoard from "../ideas/IdeasBoard";

const libraryTabs = [
  { tab: "ideas", label: "想法", icon: "bulb" },
  { tab: "schedule-templates", label: "指令模板", icon: "clock" },
  { tab: "agent-templates", label: "运行指南模板", icon: "file" },
] as const;

type BoardEntry = { id: string; name: string; description: string; meta?: string; category: string; search: string[]; route: Route };
export default function TemplateBoard({ tab, navigate }: {tab: TemplateTab; navigate: (route: Route) => void}) {
  const [creating,setCreating] = useState(false);
  const agents = tab === "agent-templates";
  const ideas = tab === "ideas";
  const label = libraryTabs.find(item => item.tab === tab)!.label;
  const close = () => setCreating(false);
  const header = (count?: string) => <PageHeader title="资料库" count={count} icon={<Icon name="templates"/>}
    navigation={<div className="settings-seg icon-seg" role="group" aria-label="资料库类型">
      {libraryTabs.map(item => <button key={item.tab} type="button" className={tab === item.tab ? "on" : ""}
        aria-pressed={tab === item.tab} aria-label={item.label} title={item.label}
        onClick={() => navigate({ view: "templates", tab: item.tab })}><Icon name={item.icon} /></button>)}
    </div>}
    actions={
      <button className="btn ghost icon-button" aria-label={"新建"+label} title={"新建"+label}
        onClick={() => setCreating(true)}><Icon name="plus"/></button>}/>;
  return <div className="main board-page">
    {ideas ? <IdeasBoard navigate={navigate} header={header} creating={creating} onCloseCreate={close}/> :
    agents ? <AgentTemplatesBoard header={header} navigate={navigate}/> :
      <ScheduleTemplatesBoard header={header} navigate={navigate} creating={creating} onCloseCreate={close}/>}
    {creating && agents && <ActionDialog wide title="新建运行指南模板" onClose={close}>
      {({ busy, onCancel, run }) => <AgentTemplateForm busy={busy} onCancel={onCancel} onSave={input => void run(async () => {
        const template = await api.saveAgentTemplate(input);
        changeAgentTemplateCatalog(template.id, template);
        navigate({ view: "agent-template", templateId: template.id, initialTitle: template.name });
      })}/>}
    </ActionDialog>}
  </div>;
}

function AgentTemplatesBoard({ navigate, header }: { header: (count?: string) => React.ReactNode; navigate: (route: Route) => void }) {
  const { value, error, retry } = useResourceRead(agentTemplateCatalog, "catalog");
  const entries = value?.templates.map((template): BoardEntry => {
    const guide = template.documents.agents?.trim();
    return {
      id: template.id, name: template.name, description: guide?.slice(0, 160) ?? "",
      meta: guide ? "AGENTS.md" : "默认运行指南", category: guide ? "written" : "blank",
      search: [template.name, guide ?? ""],
      route: { view: "agent-template", templateId: template.id, initialTitle: template.name },
    };
  });
  const key = "agent-templates";
  const board = useBoard(key, [byName]);
  const { query, viewMode: mode, active: filtered } = board;
  const scrollRef = useViewScroll(`${key}.scroll`, entries !== undefined);
  const term = query.trim().toLocaleLowerCase();
  const rows = entries?.filter(entry => board.match("category", entry.category)
    && (entry.id.toLocaleLowerCase() === term || entry.search.some(value => value.toLocaleLowerCase().includes(term))));
  rows?.sort((a, b) => a.name.localeCompare(b.name, "zh-Hans"));
  if (board.reverse) rows?.reverse();
  return <>{header(boardCount(rows?.length, entries?.length, filtered))}
    <div className="board-scroll" ref={scrollRef}>
    <BoardToolbar board={board} searchLabel="搜索运行指南模板" placeholder="搜索名称、运行指南或 ID"
      groups={[{ key: "category", label: "运行指南", options: [
        { value: "written", label: "已填写" }, { value: "blank", label: "未填写" },
      ] }]}/>
    {error && <ReadFailure message={`读取运行指南模板失败。${error}`} retry={retry} />}
    {!!value?.unreadable_templates.length && <p role="alert">模板读取失败 {value.unreadable_templates.join("、")}</p>}
    <BoardLoading loading={entries === undefined && !error} viewMode={mode} />
    {rows?.length === 0 && <EmptyState title={filtered ? "没有匹配的运行指南模板" : "还没有运行指南模板。"} />}
    {!!rows?.length && <section key={mode} className={mode === "cards" ? "ws-grid board-grid" : "board-list"} aria-label="运行指南模板列表">
      {rows.map(entry => mode === "cards"
        ? <article key={entry.id} className="ws-card full" onClick={event => {
          if (event.target instanceof Element && !event.target.closest("button, a")) navigate(entry.route);
        }}>
          <div className="ws-card-head"><button type="button" className="ws-card-title board-card-open" title={entry.name}
            onClick={() => navigate(entry.route)}><Icon name="file" /><span className="truncate">{entry.name}</span></button></div>
          <div className="ws-card-body">{entry.description && <p className="ws-card-desc" title={entry.description}>{entry.description}</p>}</div>
          <div className="ws-card-meta"><span className="muted small">{entry.meta}</span></div>
        </article>
        : <article key={entry.id} className="board-list-row">
          <button type="button" className="board-row-open" aria-label={entry.name} onClick={() => navigate(entry.route)}>
            <span className="board-list-title" title={entry.name}><Icon name="file" /><span>{entry.name}</span></span>
            <span className="board-list-meta">
              {entry.meta && <span>{entry.meta}</span>}
              {entry.description && <span className="board-list-description" title={entry.description}>{entry.description}</span>}
            </span>
          </button>
        </article>)}
    </section>}
  </div></>;
}
