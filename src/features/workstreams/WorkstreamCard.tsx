import type { ReactNode } from "react";
import { projectLabel } from "./taskPeers";
import TaskProgress from "./TaskProgress";
import { attention, priorityLabels, taskStatus } from "../../taskLabels";
import { taskDate } from "../../taskDate";
import Icon from "../../components/Icon";
import { timeAgo } from "../../components/common";
import type { Route } from "../../app/routes";
import type { WorkstreamCardData } from "../../types";
import type { Task } from "../../mobile/contracts";
import { DeviceMark } from "../workspaces/linked";
import "./workstreams.css";

type BoardTask = WorkstreamCardData | Task;

function Owner({ card }: { card: BoardTask }) {
  const name = card.owner_name || ("projects" in card && card.owner_agent_id?.slice(0, 8)) || "无负责人";
  return <span className="task-owner" title={name}>{name}</span>;
}

export function TaskStats({ card, compact }: { card: BoardTask; compact?: boolean }) {
  const priority = card.priority;
  return <>
    {card.status && <span className="task-phase" data-status={card.status}>{taskStatus[card.status]}</span>}
    {!compact && <Owner card={card} />}
    {"needs_takeover" in card && card.lead_session_id && card.needs_takeover && <span className="flow-warn">需要接续</span>}
    {(priority === "high" || priority === "urgent" || priority === "low") &&
      <span className={priority === "urgent" ? "flow-urgent" : ""}>{priorityLabels[priority]}优先级</span>}
    {!compact && card.due_at && <span className="task-due"><Icon name="clock" />{taskDate(card.due_at)} 截止</span>}
  </>;
}

function cardSummaryLine(card: BoardTask): string {
  if (card.conclusion) return card.conclusion;
  if (!("projects" in card)) return card.description;
  if (card.counts?.blocked && card.blocker) return "受阻 · " + card.blocker;
  return (card.next_step && "下一步 · " + card.next_step) || card.progress || card.description || "";
}

function Projects({ card, list }: { card: BoardTask; list: boolean }) {
  const projects = "projects" in card ? card.projects : undefined;
  const count = "projects" in card ? card.projects.length : card.project_ids?.length;
  if (!count) return null;
  if (!list || !projects) return <span className="task-project" title={projects?.map(p => projectLabel(p).label).join("、")}>
    <Icon name="project" />{count} 个项目
  </span>;
  return <>{projects.map(p => {
    const { name, workspace, label } = projectLabel(p);
    return <span key={p.id} title={label} className="task-list-project">
      {workspace ? <DeviceMark name={workspace} /> : <Icon name="project" />}
      <span>{name}</span>
    </span>;
  })}</>;
}

// Local and linked tasks share the same layout. Only the local caller supplies actions.
export function TaskBoardEntry({ card, mode, open, source, actions }: {
  card: BoardTask;
  mode: "compact" | "full" | "list";
  open: () => void;
  source?: ReactNode;
  actions?: ReactNode;
}) {
  const body = cardSummaryLine(card);
  const flags = attention(card.counts);
  const archived = "visibility" in card && card.visibility === "archived";
  const date = ("last_activity_at" in card && card.last_activity_at) || card.updated_at;
  const title = <><Icon name="tasks" /><span>{card.title}</span>{source}</>;
  const progress = <TaskProgress counts={card.counts} />;
  const time = <span className="task-time muted small" title={date}>{timeAgo(date)}</span>;

  if (mode === "list") return <article className="task-list-row">
    <button type="button" className="task-open" onClick={open}>
      <span className="task-list-copy">
        <span className="task-list-heading">
          <span className="task-list-title" title={card.title}>{title}</span>
          {archived && <span className="badge warn">已归档</span>}
          {flags.map(label => <span key={label} className="task-state" data-state={label}>{label}</span>)}
        </span>
        {body && <span className="task-list-summary" title={body}>{body}</span>}
        <span className="task-list-meta flow-card-stats">
          <TaskStats card={card} />
          <Projects card={card} list />
        </span>
      </span>
      <span className="task-list-progress">{progress}{time}</span>
    </button>
    <div className="task-list-actions">{actions}</div>
  </article>;

  return <article className={`ws-card task-card ${mode}`} onClick={open}>
    <header className="ws-card-head">
      <h3 className="ws-card-title">
        <button type="button" className="card-title-link" title={card.title} onClick={e => { e.stopPropagation(); open(); }}>
          {title}
        </button>
      </h3>
      {archived ? <span className="badge">已归档</span> : flags.length > 0 &&
        <span className="task-state" data-state={flags[0]} title={flags.join("、")}>
          {flags[0]}{flags.length > 1 && " +" + (flags.length - 1)}
        </span>}
    </header>
    <div className="ws-card-body">
      {body && <p className="ws-card-desc" title={body}>{body}</p>}
      <div className="flow-card-stats">
        <TaskStats card={card} compact />
        <Projects card={card} list={false} />
      </div>
      {progress}
    </div>
    <footer className="ws-card-meta">
      <Owner card={card} />
      {card.due_at && !archived ? <span className="task-due"><Icon name="clock" />{taskDate(card.due_at)} 截止</span> : time}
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
