import { useMemo } from "react";
import type { LinkedRoute, Route } from "../../app/routes";
import Icon from "../../components/Icon";
import AgentToolIcon from "../../components/AgentToolIcon";
import { timeAgo } from "../../components/common";
import { AGENT_TOOL_LABELS, type AgentTool, type NavigationItem } from "../../types";
import { sessionDisplayTitle } from "../sessions/sessionDisplay";
import type { Project, Session, Task } from "../../mobile/contracts";
import { DeviceMark, linkedKey, useLinked } from "./linked";

export type LinkedItem = NavigationItem & {
  route: LinkedRoute;
  name: string;
  date?: string | null;
  status?: string;
  projectKey?: string;
  project?: Project;
  task?: Task;
  remoteSession?: Session;
  sessionCount?: number;
  taskCount?: number;
  canCreate?: boolean;
  terminal?: boolean;
  isAgent?: boolean;
  created?: string;
  projects?: string[];
};

export function useLinkedItems(kind?: NavigationItem["kind"]) {
  const sources = useLinked();
  return useMemo(() => {
    const items: LinkedItem[] = [];
    for (const { name, origin, sessions, projects, tasks, agents, state, access } of sources) {
      const names = new Map(projects.map(p => [p.id, p.name]));
      const byId = new Map(projects.map(p => [p.id, p]));
      const agentProjects = new Set(agents.map(a => a.project_id));
      const control = state === "online" && access?.allow_terminal_control;
      const counts = new Map<string, number>();
      const taskCounts = new Map<string, number>();
      for (const task of tasks) for (const id of task.project_ids ?? []) taskCounts.set(id, (taskCounts.get(id) ?? 0) + 1);
      const activity = new Map<string, string>();
      for (const s of sessions) {
        if (s.project_id) counts.set(s.project_id, (counts.get(s.project_id) ?? 0) + 1);
        const time = s.last_conversation_at ?? s.last_activity_at ?? s.started_at;
        if (s.project_id && time && time > (activity.get(s.project_id) ?? "")) activity.set(s.project_id, time);
      }
      function projectFields(project?: Project) {
        return { project, sessionCount: counts.get(project?.id ?? "") ?? 0, taskCount: taskCounts.get(project?.id ?? "") ?? 0, date: project && (project.last_activity_at ?? activity.get(project.id)) };
      }
      function entry(type: "session" | "project" | "agent" | "task", id: string, title: string, hint: string): LinkedItem {
        return { name, hint, title, ref_id: linkedKey(origin, id), archived: false, agent: null,
          kind: type === "task" ? "workstream" : type, route: { view: "linked", origin, target: { kind: type, id, title } } };
      }
      if (!kind || kind === "session") for (const s of sessions) {
        const agent = s.agent as AgentTool;
        const hint = [AGENT_TOOL_LABELS[agent], s.project_id && names.get(s.project_id), s.live && "运行中"].filter(Boolean).join(" · ");
        items.push({ ...entry("session", s.id, sessionDisplayTitle(s.title), hint), agent, remoteSession: s, project: byId.get(s.project_id ?? ""), terminal: control && s.live,
          projectKey: s.project_id ? linkedKey(origin, s.project_id) : "none", date: s.last_activity_at ?? s.started_at });
      }
      if (!kind || kind === "agent") for (const a of agents) items.push({
        ...entry("agent", a.id, a.name, a.specialty ?? ""), ...projectFields(byId.get(a.project_id ?? "")),
      });
      if (!kind || kind === "project") {
        for (const p of projects) items.push({
          ...entry("project", p.id, p.name, (counts.get(p.id) ?? 0) + " 个会话"), ...projectFields(p), isAgent: agentProjects.has(p.id),
          canCreate: control && !agentProjects.has(p.id) && p.kind !== "directory_group",
        });
      }
      if (!kind || kind === "workstream") for (const t of tasks) {
        const counts = t.flow?.counts;
        const progress = counts ? counts.completed + " / " + counts.total + " 已完成" : "";
        items.push({ ...entry("task", t.id, t.title, [progress, t.description].filter(Boolean).join(" · ")), task: t, status: t.flow?.status,
          date: t.updated_at, created: t.created_at, projects: t.project_ids?.map(id => linkedKey(origin, id)) });
      }
    }
    return items;
  }, [sources, kind]);
}

// Sort the combined board, so adding a computer never creates a block above local work.
export function boardRows<T extends {
  name?: string; title?: string; path_count?: number; created_at?: string; updated_at: string; last_activity_at: string | null;
}>(local: T[] | null, linked: LinkedItem[], sort: "recent" | "name" | "created" | "paths") {
  const rows: (T | LinkedItem)[] = [...local ?? [], ...linked];
  const name = (row: T | LinkedItem) => "route" in row ? row.title : row.name ?? row.title ?? "";
  const count = (row: T | LinkedItem) => ("route" in row ? row.project?.path_count : row.path_count) ?? -1;
  const date = (row: T | LinkedItem) => {
    if (sort === "created") return ("route" in row ? row.created : row.created_at) ?? "";
    return ("route" in row ? row.date : row.last_activity_at ?? row.updated_at) ?? "";
  };
  return rows.sort((a, b) => {
    if (sort === "paths" && count(a) !== count(b)) return count(b) - count(a);
    if (sort === "name" || sort === "paths") return name(a).localeCompare(name(b), "zh-Hans");
    return date(b).localeCompare(date(a));
  });
}

export function matchesLinked(item: LinkedItem, query: string) {
  const text = [item.title, item.hint, item.name, item.route.target.id].join(" ").toLocaleLowerCase();
  return query.trim().toLocaleLowerCase().split(/\s+/).every(term => text.includes(term));
}

export function LinkedEntry({ item, navigate, mode }: {
  item: LinkedItem; navigate: (route: Route) => void; mode: "cards" | "list";
}) {
  const { route, remoteSession: session, project, task } = item;
  const open = () => navigate(route);
  const kind = session ? "session" : task ? "task" : "project";
  const agent = item.kind === "agent";
  const title = <>
    {item.agent ? <AgentToolIcon agent={item.agent} size={16} /> :
      <Icon name={task ? "tasks" : agent || item.isAgent ? "spark" : "project"} />}
    <span className="truncate">{item.title}</span>
    {item.isAgent && <span className="badge accent">智能体</span>}
    <DeviceMark name={item.name} origin={route.origin} />
  </>;
  const actions = <>
    {item.terminal && <button type="button" className="btn small ghost icon-button terminal-running"
      aria-label={"切回终端：" + item.title} title="切回终端"
      onClick={() => navigate({ ...route, target: { ...route.target, entry: "terminal" } })}><Icon name="terminal" /></button>}
    {item.canCreate && <button type="button" className="btn small ghost icon-button" title="新建会话"
      aria-label={"新建会话：" + item.title}
      onClick={() => navigate({ ...route, target: { ...route.target, create: true } })}><Icon name="plus" /></button>}
  </>;
  const time = <span className="muted small">{timeAgo(item.date)}</span>;
  const projectLabel = project && <span className={mode === "list" ? "session-list-tag" : "session-card-prop"}>
    <Icon name="project" /><span className="truncate">{project.name}</span></span>;
  const counts = task?.flow?.counts;
  const stats = session ? <>
    {session.latest_message_seq != null
      ? <span title="历史消息"><Icon name="chatLines" />{session.latest_message_seq}<span>消息</span></span>
      : <span>{AGENT_TOOL_LABELS[session.agent as AgentTool]}</span>}
    {session.live && <span className="terminal-running"><Icon name="terminal" />运行中</span>}
  </> : task ? <>
    {counts && <span><Icon name="tasksExpanded" />{counts.completed}/{counts.total}</span>}
    {!!counts?.blocked && <span className="flow-warn">{counts.blocked} 受阻</span>}
    {!!task.project_ids?.length && <span><Icon name="project" />{task.project_ids.length} 个项目</span>}
  </> : agent ? <span className="truncate">{item.hint}</span> : <>
    {project?.path_count != null && <span><Icon name="folder" />{project.path_count}<span>目录</span></span>}
    <span><Icon name="tasks" />{item.taskCount}<span>任务</span></span>
    <span><Icon name="chat" />{item.sessionCount}<span>会话</span></span>
  </>;
  if (mode === "list") return <article className={kind + "-list-row"}>
    <button type="button" className={kind + "-open"} onClick={open}>
      <span className={kind + "-list-title"} title={item.title}>{title}</span>
      <span className={kind + "-list-meta"}>{session ? <><span>{AGENT_TOOL_LABELS[session.agent as AgentTool]}</span>{projectLabel}</> : stats}{time}</span>
      {task?.description && <span className="task-list-summary">{task.description}</span>}
    </button>
    <div className={kind + "-list-actions"}>{actions}</div>
  </article>;
  return <article className={"ws-card full " + kind + "-card"} onClick={event => {
    if (!(event.target as Element).closest("button")) open();
  }}>
    <header className="ws-card-head">
      <button type="button" className="ws-card-title board-card-open" title={item.title} onClick={open}>{title}</button>
    </header>
    <div className={session ? "session-card-body" : "ws-card-body"}>
      <div className={task ? "board-stats flow-card-stats" : "board-stats"}>{stats}</div>
      {session && projectLabel}
      {task?.description && <p className="ws-card-desc">{task.description}</p>}
    </div>
    <footer className={session ? "ws-card-meta session-card-meta" : "ws-card-meta"}>
      {agent ? <span className="muted small">{item.sessionCount} 会话 · {time}</span> : time}
      <div className="ws-card-actions">{actions}</div>
    </footer>
  </article>;
}
