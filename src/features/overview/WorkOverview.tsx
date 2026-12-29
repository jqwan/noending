import type { ReactNode } from "react";
import { removedTargets } from "../../app/removedTargets";
import type { Route } from "../../app/routes";
import BoardLoading from "../../components/BoardLoading";
import { ReadFailure } from "../../components/ActionDialog";
import { DetailList, DetailListRow, DetailLoading, DetailSection } from "../../components/DetailSection";
import EmptyState from "../../components/EmptyState";
import Icon, { type IconName } from "../../components/Icon";
import { timeAgo, useRefreshSignal } from "../../components/common";
import { useResourceRead } from "../../hooks/useResourceRead";
import { useViewScroll } from "../../hooks/useViewState";
import PageHeader from "../../layout/PageHeader";
import { attention, progressTotal } from "../../taskLabels";
import type { OverviewTask } from "../../types";
import { recentIdeas } from "../ideas/resources";
import { projectLabel } from "../workstreams/taskPeers";
import TaskProgress from "../workstreams/TaskProgress";
import "../workstreams/workstreams.css";
import { overviewTasks } from "../workstreams/resources";
import "./overview.css";

const recentLimit = 5;
type TaskEntry = { task: OverviewTask; flags: string[] };

function recentFirst(a: { updated_at: string }, b: { updated_at: string }) {
  return Date.parse(b.updated_at) - Date.parse(a.updated_at);
}

function groupTasks(tasks: OverviewTask[]) {
  const pending: TaskEntry[] = [];
  const active: TaskEntry[] = [];
  const completed: TaskEntry[] = [];
  for (const task of tasks.filter(t => t.visibility === "normal" && !removedTargets.workstreams.has(t.id)).sort(recentFirst)) {
    // Cancellation does not prove that an earlier execution stopped.
    if (task.status === "cancelled" && !task.counts?.checks && !task.cleanup_issue) continue;
    const flags = attention(task.counts);
    if (task.cleanup_issue) flags.push(task.delivery_incomplete ? "交付不完整" : "清理受阻");
    if (task.status === "active") {
      if (task.needs_takeover) flags.push(task.lead_session_id ? "待交接" : "待指定负责人");
      else if (task.counts?.completed && task.counts.completed === progressTotal(task.counts) && task.pending_count === 0) {
        flags.push("待交付");
      }
    }
    if (flags.length) pending.push({ task, flags });
    else if (task.status === "active") active.push({ task, flags });
    else if (task.status === "completed") completed.push({ task, flags });
  }
  const closedAt = ({ task }: TaskEntry) => Date.parse(task.closed_at || task.updated_at);
  completed.sort((a, b) => closedAt(b) - closedAt(a));
  return { pending, active, completed: completed.slice(0, recentLimit) };
}

function BoardLink({ label, onOpen }: { label: string; onOpen: () => void }) {
  return <button type="button" className="btn ghost icon-button small" title={label} aria-label={label} onClick={onOpen}>
    <Icon name="arrowUpRight" />
  </button>;
}

function Group({ id, label, icon, rows, empty, actions }: {
  id: string; label: string; icon: IconName; rows: ReactNode[] | undefined; empty: string; actions?: ReactNode;
}) {
  return <DetailSection className={`overview-${id}`} sectionId={`overview-${id}`} label={label} actions={actions}
    title={<><Icon name={icon} />{label}{rows && <span className="overview-count">{rows.length}</span>}</>}>
    {!rows ? <DetailLoading>正在读取{label}…</DetailLoading>
      : rows.length ? <DetailList label={`${label}列表`}>{rows}</DetailList>
      : <p className="detail-empty">{empty}</p>}
  </DetailSection>;
}

function metadata(project: string | null, date: string, closed = false) {
  return <span className="overview-meta">
    {project && <span className="truncate" title={project}>{project}</span>}
    <time dateTime={date} title={date}>{timeAgo(date)}{closed ? "交付" : "更新"}</time>
  </span>;
}

export default function WorkOverview({ navigate }: { navigate: (route: Route) => void }) {
  const tasks = useResourceRead(overviewTasks, "overview");
  const ideas = useResourceRead(recentIdeas, "overview");
  const refresh = () => { tasks.retry(); ideas.retry(); };
  useRefreshSignal(refresh);
  const scroll = useViewScroll("overview.scroll", !!(tasks.value || tasks.error) && !!(ideas.value || ideas.error));
  const groups = tasks.value && groupTasks(tasks.value);
  const taskRow = ({ task, flags }: TaskEntry) => {
    const projects = task.projects.map(project => projectLabel(project).label).join("、");
    const incident = task.incident;
    const open = () => navigate({ view: "workstream", workstreamId: task.id, initialTitle: task.title,
      ...(incident && { itemId: incident.item_id }) });
    return <DetailListRow key={task.id} titleHint={task.title} title={
      <span className="overview-heading">
        <span className="truncate">{task.title}</span>
        {flags.map(label => <span key={label} className="task-state" data-state={label}>{label}</span>)}
      </span>
    }
      description={<>
        {incident && <span className="overview-cause truncate" title={incident.cause}>{incident.cause}</span>}
        {task.cleanup_issue && <span className="overview-cause truncate" title={task.cleanup_issue}>{task.cleanup_issue}</span>}
        {metadata(projects, task.closed_at || task.updated_at, !!task.closed_at)}
        {!flags.length && task.status === "active" && <TaskProgress counts={task.counts} />}
      </>}
      onOpen={open} />;
  };
  const notes = ideas.value?.items.filter(idea => !removedTargets.ideas.has(idea.id)).sort(recentFirst);
  const hasWork = groups && (groups.pending.length || groups.active.length || groups.completed.length);
  const blank = !hasWork && !notes?.length && !tasks.error && !ideas.error;
  const openTasks = () => navigate({ view: "workstreams" });
  const openIdeas = () => navigate({ view: "templates", tab: "ideas" });
  return <div className="main board-page work-overview">
    <PageHeader title="工作概览" icon={<Icon name="home" />} count="本机工作区"
      actions={<button className="btn ghost icon-button" title="刷新工作概览" aria-label="刷新工作概览" onClick={refresh}>
        <Icon name="refresh" />
      </button>} />
    <div className="board-scroll" ref={scroll}>
      {blank && (!groups || !notes) ? <BoardLoading loading viewMode="cards" />
        : blank ? <EmptyState title="暂无任务和想法" hint="在任务看板跟进工作，或先记下一条想法。"
        actions={<>
          <button className="btn" onClick={openTasks}>任务看板</button>
          <button className="btn" onClick={openIdeas}>全部想法</button>
        </>} /> : <div className="overview-grid">
        <div className="overview-column">
          {tasks.error && <ReadFailure message={groups ? "任务刷新失败，仍显示上次结果。" : "无法读取任务。"} retry={tasks.retry} />}
          {(groups || !tasks.error) && <>
            <Group id="pending" label="待处理" icon="inbox" rows={groups?.pending.map(taskRow)} empty="暂无需要处理的任务"
              actions={<BoardLink label="任务看板" onOpen={openTasks} />} />
            <Group id="active" label="进行中" icon="pulse" rows={groups?.active.map(taskRow)} empty="暂无进行中的任务" />
          </>}
        </div>
        <div className="overview-column">
          {(groups || !tasks.error) && <Group id="completed" label="近期交付" icon="check"
            rows={groups?.completed.map(taskRow)} empty="暂无已交付的任务" />}
          {ideas.error && <ReadFailure message={notes ? "想法刷新失败，仍显示上次结果。" : "无法读取想法。"} retry={ideas.retry} />}
          {(notes || !ideas.error) && <Group id="ideas" label="想法" icon="bulb" empty="暂无想法"
            actions={<BoardLink label="全部想法" onOpen={openIdeas} />}
            rows={notes?.slice(0, recentLimit).map(idea => <DetailListRow key={idea.id} title={idea.title}
              description={metadata(idea.project_id && idea.project_name, idea.updated_at)}
              onOpen={() => navigate({ view: "idea", ideaId: idea.id, initialTitle: idea.title })} />)} />}
        </div>
      </div>}
    </div>
  </div>;
}
