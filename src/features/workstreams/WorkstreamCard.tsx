import { taskDate } from "../../taskDate";
import { priorityLabels, taskStatus } from "./taskSpace";
import Icon from "../../components/Icon";
import { timeAgo } from "../../components/common";
import type { Route } from "../../app/routes";
import { type WorkstreamCardData } from "../../types";

export function TaskStats({ card }: { card: WorkstreamCardData }) {
  const n = card.counts;
  return <>
    <span>{card.owner_name || (card.owner_agent_id ? card.owner_agent_id : "无负责人")}</span>
    {card.owner_agent_id && card.needs_takeover && <span className="flow-warn">需要接续</span>}
    {!!card.pending_count && <span>{card.pending_count} 轮待处理</span>}
    {card.status && <span>{taskStatus[card.status]}</span>}
    {card.priority && card.priority !== "normal" && <span className={card.priority === "urgent" ? "flow-urgent" : ""}>{priorityLabels[card.priority]}优先级</span>}
    {n && n.total > 0 && <span title="已完成事项"><Icon name="tasksExpanded" />{n.completed}/{n.total}</span>}
    {!!n?.blocked && <span className="flow-warn">{n.blocked} 受阻</span>}
    {!!n?.review && <span>{n.review} 待验收</span>}
    {card.due_at && <span title={taskDate(card.due_at)}><Icon name="clock" />{taskDate(card.due_at)} 截止</span>}
  </>;
}

/** 卡片概览：优先展示实际进展。 */
export function cardSummaryLine(card: WorkstreamCardData): string {
  return [card.blocker,card.progress,card.next_step].filter(Boolean).join(" · ") || card.conclusion || card.goal || card.description || "";
}

/**
 * 点击卡片进入任务详情。
 * 卡片提供归档、取消归档和永久删除。
 */
export default function WorkstreamCard({ card, mode, navigate, onArchive, onRestore, onDelete, busy = false }: {
  card: WorkstreamCardData;
  mode: "compact" | "full";
  navigate: (r: Route) => void;
  onArchive?: (card: WorkstreamCardData) => void;
  onRestore?: (card: WorkstreamCardData) => void;
  onDelete?: (card: WorkstreamCardData) => void;
  busy?: boolean;
}) {
  const openDetail = () => navigate({ view: "workstream", workstreamId: card.id, initialTitle: card.title });

  const body = cardSummaryLine(card);
  const archived = card.visibility === "archived";

  return (
    <article className={`ws-card task-card ${mode}`} onClick={openDetail}>
      <header className="ws-card-head">
        {/* 单行截断（.ws-card-title）与两行 clamp（.ws-card-body）都靠 title
            把完整内容留给用户，否则长标题在窄窗口里就永久丢了。 */}
        <h3 className="ws-card-title">
          <button className="card-title-link" title={card.title} onClick={e => { e.stopPropagation(); openDetail(); }}>
            <Icon name="tasks" />
            <span>{card.title}</span>
          </button>
        </h3>
        <div className="ws-card-side">
          {archived && <span className="badge">已归档</span>}
        </div>
      </header>

      <div className="ws-card-body">
        <div className="board-stats flow-card-stats">
          <TaskStats card={card} />
          {card.projects.length > 0 && (
            <span
              className="task-project"
              title={card.projects.map((p) => p.name).join("、")}
            >
              <Icon name="project" />
              {card.projects.length}<span>个项目</span>
              <span className="sr-only">{card.projects.length} 个项目</span>
            </span>
          )}
        </div>
        {body && <p className="ws-card-desc" title={body}>{body}</p>}
      </div>

      <footer className="ws-card-meta">
        <span className="muted small">
          {timeAgo(card.last_activity_at ?? card.updated_at)}
        </span>
        <div className="ws-card-actions" onClick={(e) => e.stopPropagation()}>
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
        </div>
      </footer>
    </article>
  );
}
