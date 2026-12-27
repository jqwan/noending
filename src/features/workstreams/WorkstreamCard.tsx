import type { ReactNode } from "react";
import { projectLabel } from "./taskPeers";
import { branchSummary, developmentLabels } from "./development";
import TaskProgress from "./TaskProgress";
import { attention, priorityLabels, taskLeadLabel, taskStatus } from "../../taskLabels";
import { taskDate } from "../../taskDate";
import Icon from "../../components/Icon";
import { timeAgo } from "../../components/common";
import type { Route } from "../../app/routes";
import type { WorkstreamCardData, WorkstreamProject } from "../../types";
import type { Task } from "../../mobile/contracts";
import { DeviceMark } from "../workspaces/linked";
import "./workstreams.css";
import "./TaskBoard.css";

type BoardTask = WorkstreamCardData | Task;

function Owner({ card }: { card: BoardTask }) {
  return <span className="task-owner truncate" title={card.lead_session_id ?? undefined}>{taskLeadLabel(card)}</span>;
}

function Due({ date }: { date: string }) {
  return <span className="task-due"><Icon name="clock" />{taskDate(date)} 截止</span>;
}

export function TaskStats({ card, compact }: { card: BoardTask; compact?: boolean }) {
  const priority = card.priority;
  return <>
    {card.status && <span className="task-phase" data-status={card.status}>{taskStatus[card.status]}</span>}
    {!compact && <Owner card={card} />}
    {"needs_takeover" in card && card.lead_session_id && card.needs_takeover && <span className="flow-warn">需重新指定负责会话</span>}
    {(priority === "high" || priority === "urgent" || priority === "low") &&
      <span className={priority === "urgent" ? "flow-urgent" : ""}>{priorityLabels[priority]}优先级</span>}
    {!compact && card.due_at && <Due date={card.due_at} />}
  </>;
}

function Projects({ card, list, projects }: { card: BoardTask; list: boolean; projects?: WorkstreamProject[] }) {
  const count = "projects" in card ? card.projects.length : card.project_ids?.length;
  if (!count) return null;
  const agent = count === 1 && (projects?.[0]?.is_agent ? projects[0].name
    : "agent_project_name" in card && card.agent_project_name);
  if (agent) return <span className="task-project" title={"智能体项目 · " + agent}>
    <Icon name="spark" /><span className="truncate">{agent}</span>
  </span>;
  if (!list || projects?.length !== count) return <span className="task-project" title={projects?.map(p => projectLabel(p).label).join("、")}>
    <Icon name="project" />{count} 个项目
  </span>;
  return <>{projects.map(p => {
    const { name, workspace, label } = projectLabel(p);
    return <span key={p.id} title={label} className="task-project">
      {workspace ? <DeviceMark name={workspace} /> : <Icon name={p.is_agent ? "spark" : "project"} />}
      <span className="truncate">{name}</span>
    </span>;
  })}</>;
}

// Local and linked tasks share the same layout. Only the local caller supplies actions.
export function TaskBoardEntry({ card, mode, open, source, actions, taskProjects }: {
  taskProjects?: WorkstreamProject[];
  card: BoardTask;
  mode: "compact" | "full" | "list";
  open: () => void;
  source?: ReactNode;
  actions?: ReactNode;
}) {
  const projects = "projects" in card ? card.projects : taskProjects;
  const body = card.conclusion || card.description;
  const flags = attention(card.counts);
  const branches = "development" in card ? card.development : undefined;
  const states = new Set(branches?.map(row => row.state));
  const mergeStates = [...states].map(state => <span key={state} className="task-state" data-state={developmentLabels[state]}
    title={branches?.filter(row => row.state === state).map(branchSummary).join("\n")}>{developmentLabels[state]}</span>);
  const archived = "visibility" in card && card.visibility === "archived";
  const date = ("last_activity_at" in card && card.last_activity_at) || card.updated_at;
  const title = <><Icon name="tasks" /><span className="truncate">{card.title}</span>{source}</>;
  const progress = <TaskProgress counts={card.counts} />;
  const time = <span className="muted small" title={date}>{timeAgo(date)}</span>;

  if (mode === "list") return <article className="task-list-row">
    <button type="button" className="board-row-open task-entry" onClick={open}>
      <span className="task-entry-heading">
        <span className="task-list-title" title={card.title}>{title}</span>
        {archived && <span className="badge warn">已归档</span>}
        {flags.map(label => <span key={label} className="task-state" data-state={label}>{label}</span>)}
      </span>
      {body && <span className="task-list-summary" title={body}>{body}</span>}
      <span className="task-list-meta">
        <TaskStats card={card} />
        {mergeStates}
        <Projects card={card} projects={projects} list />
      </span>
      <span className="task-entry-progress">{progress}{time}</span>
    </button>
    {actions && <div className="task-list-actions">{actions}</div>}
  </article>;

  return <article className={`ws-card task-board-card ${mode}`} onClick={event => {
    if (event.target instanceof Element && !event.target.closest("button, a")) open();
  }}>
    <header className="ws-card-head">
      <button type="button" className="ws-card-title board-card-open" title={card.title} onClick={open}>
        {title}
      </button>
      {archived ? <span className="badge">已归档</span> : flags.length > 0 &&
        <span className="task-state" data-state={flags[0]} title={flags.join("、")}>
          {flags[0]}{flags.length > 1 && " +" + (flags.length - 1)}
        </span>}
    </header>
    <div className="ws-card-body">
      {body && <p className="ws-card-desc" title={body}>{body}</p>}
      <div className="board-list-meta">
        <TaskStats card={card} compact />
        {mergeStates}
        <Projects card={card} projects={projects} list={false} />
        {card.due_at && !archived && <Due date={card.due_at} />}
      </div>
      {progress}
    </div>
    <footer className="ws-card-meta">
      <Owner card={card} />
      {time}
      {actions && <div className="ws-card-actions" onClick={e => e.stopPropagation()}>{actions}</div>}
    </footer>
  </article>;
}

export default function WorkstreamCard({ card, mode, navigate, onArchive, onRestore, onDelete, busy = false }: {
  card: WorkstreamCardData;
  mode: "compact" | "full" | "list";
  navigate: (r: Route) => void;
  onArchive?: (card: WorkstreamCardData) => void;
  onRestore?: (card: WorkstreamCardData) => void;
  onDelete?: (card: WorkstreamCardData) => void;
  busy?: boolean;
}) {
  const archived = card.visibility === "archived";
  return <TaskBoardEntry card={card} mode={mode}
    open={() => navigate({ view: "workstream", workstreamId: card.id, initialTitle: card.title })}
    actions={<>
      <button className="btn small ghost icon-button" disabled={busy}
        aria-label={archived ? `取消归档${card.title}` : `归档${card.title}`}
        title={archived ? "取消归档" : "归档"}
        onClick={() => archived ? onRestore?.(card) : onArchive?.(card)}>
        <Icon name={archived ? "unarchive" : "archive"} />
      </button>
      {archived && <button className="btn small ghost icon-button danger" disabled={busy}
        aria-label={`永久删除${card.title}`} title="永久删除" onClick={() => onDelete?.(card)}>
        <Icon name="trash" />
      </button>}
    </>} />;
}
