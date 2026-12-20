import { useMemo } from "react";
import type { RepositoryGroups } from "./repositories";
import type { LinkedRoute, Route } from "../../app/routes";
import Icon from "../../components/Icon";
import AgentToolIcon from "../../components/AgentToolIcon";
import { timeAgo } from "../../components/common";
import { AGENT_TOOL_LABELS, type AgentTool, type NavigationItem } from "../../types";
import { sessionDisplayTitle } from "../sessions/sessionDisplay";
import type { Project } from "../../mobile/contracts";
import { DeviceMark, linkedKey, useLinked } from "./linked";

export type LinkedItem = NavigationItem & {
  route: LinkedRoute;
  name: string;
  date?: string | null;
  status?: string;
  projectKey?: string;
  project?: Project;
  created?: string;
  projects?: string[];
};

export function useLinkedItems(kind?: NavigationItem["kind"]) {
  const sources = useLinked();
  return useMemo(() => {
    const items: LinkedItem[] = [];
    for (const { name, origin, sessions, projects, tasks, agents } of sources) {
      const names = new Map(projects.map(p => [p.id, p.name]));
      const byId = new Map(projects.map(p => [p.id, p]));
      const activity = new Map<string, string>();
      for (const s of sessions) {
        const time = s.last_conversation_at ?? s.last_activity_at ?? s.started_at;
        if (s.project_id && time && time > (activity.get(s.project_id) ?? "")) activity.set(s.project_id, time);
      }
      function projectFields(project?: Project) {
        return { project, date: project && (project.last_activity_at ?? activity.get(project.id)) };
      }
      function entry(type: "session" | "project" | "agent" | "task", id: string, title: string, hint: string): LinkedItem {
        return { name, hint, title, ref_id: linkedKey(origin, id), archived: false, agent: null,
          kind: type === "task" ? "workstream" : type, route: { view: "linked", origin, target: { kind: type, id, title } } };
      }
      if (!kind || kind === "session") for (const s of sessions) {
        const agent = s.agent as AgentTool;
        const hint = [AGENT_TOOL_LABELS[agent], s.project_id && names.get(s.project_id), s.live && "运行中"].filter(Boolean).join(" · ");
        items.push({ ...entry("session", s.id, sessionDisplayTitle(s.title), hint), agent,
          projectKey: s.project_id ? linkedKey(origin, s.project_id) : "none", date: s.last_activity_at ?? s.started_at });
      }
      if (!kind || kind === "agent") for (const a of agents) items.push({
        ...entry("agent", a.id, a.name, a.specialty ?? ""), ...projectFields(byId.get(a.project_id ?? "")),
      });
      if (!kind || kind === "project") {
        const counts = new Map<string, number>();
        for (const s of sessions) if (s.project_id) counts.set(s.project_id, (counts.get(s.project_id) ?? 0) + 1);
        for (const p of projects) items.push({
          ...entry("project", p.id, p.name, (counts.get(p.id) ?? 0) + " 个会话"), ...projectFields(p),
        });
      }
      if (!kind || kind === "workstream") for (const t of tasks) {
        const counts = t.flow?.counts;
        const progress = counts ? counts.completed + " / " + counts.total + " 已完成" : "";
        items.push({ ...entry("task", t.id, t.title, [progress, t.description].filter(Boolean).join(" · ")), status: t.flow?.status,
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

export function matchesLinked(item: LinkedItem, query: string, repositories?: RepositoryGroups) {
  const aliases = item.kind === "workstream" ? item.projects?.map(id => repositories?.aliases(id)).join(" ")
    : repositories?.aliases(item.kind === "project" ? item.ref_id : item.projectKey);
  const text = [item.title, item.hint, item.name, item.route.target.id, aliases].join(" ").toLocaleLowerCase();
  return query.trim().toLocaleLowerCase().split(/\s+/).every(term => text.includes(term));
}

export function LinkedEntry({ item, navigate, mode }: {
  item: LinkedItem; navigate: (route: Route) => void; mode: "cards" | "list";
}) {
  return <button type="button" className={mode === "cards" ? "ws-card full linked-entry" : "linked-entry linked-row"}
    onClick={() => navigate(item.route)}>
    <span className="linked-entry-head">
      {item.agent ? <AgentToolIcon agent={item.agent} size={16} /> :
        <Icon name={item.kind === "workstream" ? "tasks" : item.kind === "agent" ? "spark" : "project"} />}
      <span className="truncate" title={item.title}>{item.title}</span>
      <DeviceMark name={item.name} origin={item.route.origin} />
    </span>
    {item.hint && <span className="muted small truncate" title={item.hint}>{item.hint}</span>}
    {item.date && <span className="muted small">{timeAgo(item.date)}</span>}
  </button>;
}
