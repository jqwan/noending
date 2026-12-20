import { AGENT_TOOL_LABELS, type AgentTool, type TerminalSummary, type SessionListItem, type ProjectCardData, type TerminalResumeState } from "../types";
import type { RepositoryGroups } from "../features/workspaces/repositories";
import { linkedKey, type LinkedSource } from "../features/workspaces/linked";
import { FORMAT_CAPS } from "../features/sessions/sessionFormats";
import { terminalContinueState } from "../features/sessions/continueDesktop";

export type SidebarFilterKey = "recent5Days" | "unarchived" | "canContinue";

export const SIDEBAR_FILTER_OPTIONS: Array<{ key: SidebarFilterKey; label: string }> = [
  { key: "recent5Days", label: "最近5天" },
  { key: "unarchived", label: "未归档" },
  { key: "canContinue", label: "可终端继续" },
];

export function isSidebarFilters(value: unknown): value is SidebarFilterKey[] {
  return Array.isArray(value) && value.every(item => SIDEBAR_FILTER_OPTIONS.some(option => option.key === item));
}

export type SidebarGroupBy = "project" | "agent" | "none";

export const SIDEBAR_GROUP_OPTIONS: Array<{
  key: SidebarGroupBy;
  label: string;
  fullLabel: string;
  icon: "tasks" | "project" | "agent" | "chat";
}> = [
  { key: "project", label: "项目", fullLabel: "按项目归类", icon: "project" },
  { key: "agent", label: "运行工具", fullLabel: "按运行工具归类", icon: "agent" },
  { key: "none", label: "会话", fullLabel: "不分组（全部会话）", icon: "chat" },
];

export type SidebarSortKey = "createdAt" | "updatedAt";

export const SIDEBAR_SORT_OPTIONS: Array<{ key: SidebarSortKey; label: string }> = [
  { key: "createdAt", label: "创建时间" },
  { key: "updatedAt", label: "最近更新" },
];

export const PINNED_STORAGE_KEY = "noending.sidebar.pinnedSessions";

export function getStoredPinnedSessions(): string[] {
  try {
    const raw = localStorage.getItem(PINNED_STORAGE_KEY);
    if (!raw) return [];
    const parsed = JSON.parse(raw);
    return Array.isArray(parsed) ? parsed.filter((id): id is string => typeof id === "string") : [];
  } catch {
    return [];
  }
}

const FIVE_DAYS_MS = 5 * 24 * 60 * 60 * 1000;
export const MAX_GROUP_SESSIONS_DEFAULT = 5;

function sessionConversationTime(session: { last_conversation_at?: string | null }): number | null {
  if (!session.last_conversation_at) return null;
  const time = new Date(session.last_conversation_at).getTime();
  return isNaN(time) ? null : time;
}

function sessionCreatedTime(session: {
  started_at?: string | null;
  last_conversation_at?: string | null;
  last_activity_at?: string | null;
  terminals?: TerminalSummary[];
}): number {
  if (session.started_at) {
    const t = Date.parse(session.started_at);
    if (!isNaN(t) && t > 0) return t;
  }
  if (session.terminals && session.terminals.length > 0 && session.terminals[0].created_at) {
    const t = Date.parse(session.terminals[0].created_at);
    if (!isNaN(t) && t > 0) return t;
  }
  if (session.last_conversation_at) {
    const t = Date.parse(session.last_conversation_at);
    if (!isNaN(t) && t > 0) return t;
  }
  if (session.last_activity_at) {
    const t = Date.parse(session.last_activity_at);
    if (!isNaN(t) && t > 0) return t;
  }
  return 0;
}

function sessionUpdatedTime(session: {
  last_conversation_at?: string | null;
  started_at?: string | null;
  last_activity_at?: string | null;
  terminals?: TerminalSummary[];
}): number {
  if (session.last_conversation_at) {
    const t = Date.parse(session.last_conversation_at);
    if (!isNaN(t) && t > 0) return t;
  }
  return sessionCreatedTime(session);
}

export function compareSidebarSessions(
  a: SidebarSession,
  b: SidebarSession,
  sortBy: SidebarSortKey = "createdAt",
): number {
  const timeA = sortBy === "updatedAt" ? sessionUpdatedTime(a) : sessionCreatedTime(a);
  const timeB = sortBy === "updatedAt" ? sessionUpdatedTime(b) : sessionCreatedTime(b);
  const diff = timeB - timeA;
  return diff !== 0 ? diff : a.id.localeCompare(b.id);
}

function isSessionWithinFiveDays(
  session: {
    last_conversation_at?: string | null;
    terminals?: TerminalSummary[];
  },
  now = Date.now(),
): boolean {
  const time = sessionConversationTime(session)
    ?? (session.terminals && session.terminals.length > 0 && session.terminals[0].created_at ? Date.parse(session.terminals[0].created_at) : null);
  if (time === null || isNaN(time)) return false;
  const diff = now - time;
  return diff >= -60000 && diff <= FIVE_DAYS_MS;
}

function isSessionTerminalContinuable(
  session: { id: string; archived_at?: string | null; terminals?: TerminalSummary[] },
  resume: TerminalResumeState | undefined,
): boolean {
  return !terminalContinueState(session.id, session.terminals ?? [], resume, !!session.archived_at).disabled;
}

export type SidebarSession = Pick<SessionListItem, "id" | "agent" | "title" | "cwd" | "project_id" | "last_conversation_at" | "archived_at"> & {
  linked?: { origin: string; name: string; id: string; project: string; live: boolean; canResume: boolean; activity: LinkedSource["sessions"][number]["activity"] };
  source_kind?: string;
  sessionId: string | null;
  terminals: TerminalSummary[];
  activityAt: number;
  started_at?: string | null;
  last_activity_at?: string | null;
};

export function linkedSidebarRows(sources: LinkedSource[]): SidebarSession[] {
  return sources.flatMap(source => {
    const names = new Map(source.projects.map(project => [project.id, project.name]));
    const { origin, name } = source;
    return source.sessions.map(row => ({
      id: linkedKey(origin, row.id), sessionId: null, terminals: [], cwd: null,
      agent: row.agent as AgentTool, title: row.title, archived_at: row.archived_at,
      project_id: linkedKey(origin, row.project_id ?? ""),
      started_at: row.started_at, last_activity_at: row.last_activity_at,
      last_conversation_at: row.last_conversation_at ?? row.last_activity_at,
      activityAt: Date.parse(row.last_activity_at ?? "") || 0,
      linked: { origin, name, id: row.id, live: row.live, canResume: row.can_resume === true && !row.archived_at, activity: row.activity,
        project: row.project_id ? names.get(row.project_id) ?? "未知项目" : "无项目" },
    }));
  });
}

export function mergeSidebarSessions(
  sessions: SessionListItem[],
  terminals: TerminalSummary[],
  filters: SidebarFilterKey[] = [],
  sortBy: SidebarSortKey = "createdAt",
  resumeStates: Record<string, TerminalResumeState> = {},
  linked: SidebarSession[] = [],
): SidebarSession[] {
  const rows = new Map<string, SidebarSession>();
  for (const session of sessions) {
    rows.set(session.id, {
      ...session,
      sessionId: session.id,
      terminals: [],
      activityAt: sessionConversationTime(session) ?? 0,
      started_at: session.started_at,
      last_activity_at: session.last_activity_at,
    });
  }
  for (const terminal of terminals) {
    const key = terminal.session_id ?? `terminal:${terminal.terminal_id}`;
    let row = rows.get(key);
    if (!row) {
      row = {
        id: key,
        sessionId: terminal.session_id,
        agent: terminal.agent,
        title: terminal.session_title ?? "新会话",
        cwd: terminal.cwd,
        project_id: null,
        last_conversation_at: null,
        archived_at: null,
        started_at: terminal.created_at,
        last_activity_at: terminal.created_at,
        terminals: [],
        activityAt: 0,
      };
      rows.set(key, row);
    }
    row.terminals.push(terminal);
    row.activityAt = Math.max(row.activityAt, Date.parse(terminal.created_at) || 0);
  }

  for (const row of linked) rows.set(row.id, row);
  const now = Date.now();
  const filterRecent = filters.includes("recent5Days");
  const filterUnarchived = filters.includes("unarchived");
  const filterCanContinue = filters.includes("canContinue");

  const result: SidebarSession[] = [];
  for (const row of rows.values()) {
    const hasTerminal = row.terminals.length > 0 || row.linked?.live;
    if (filterRecent && !isSessionWithinFiveDays(row, now) && !hasTerminal) {
      continue;
    }
    if (filterUnarchived && row.archived_at && !hasTerminal) {
      continue;
    }
    if (filterCanContinue && !hasTerminal && (row.linked ? !row.linked.canResume : !isSessionTerminalContinuable(row, resumeStates[row.id]))) {
      continue;
    }
    result.push(row);
  }

  return result.sort((a, b) => compareSidebarSessions(a, b, sortBy));
}

export interface SidebarSessionGroup {
  id: string;
  title: string;
  device?: { origin: string; name: string };
  latestTime: number;
  sessions: SidebarSession[];
}

function isAgentTerminalContinuable(agentKey: string): boolean {
  if (FORMAT_CAPS[agentKey]?.terminal) return true;
  if (agentKey === "antigravity" && FORMAT_CAPS.antigravity_cli?.terminal) return true;
  if (FORMAT_CAPS[`${agentKey}_cli`]?.terminal) return true;
  return false;
}

function getProjectGroupTime(
  group: SidebarSessionGroup,
  projectMap: Map<string, ProjectCardData>,
  sortBy: SidebarSortKey = "createdAt",
): number {
  if (group.id !== "__unassigned_project__" && projectMap.has(group.id)) {
    const card = projectMap.get(group.id)!;
    if (sortBy === "updatedAt") {
      const raw = card.last_activity_at || card.updated_at || card.created_at;
      if (raw) {
        const t = Date.parse(raw);
        if (!isNaN(t) && t > 0) return Math.max(t, group.latestTime);
      }
    } else {
      if (card.created_at) {
        const t = Date.parse(card.created_at);
        if (!isNaN(t) && t > 0) return Math.max(t, group.latestTime);
      }
    }
  }
  return group.latestTime;
}

function isAgentGroupContinuable(group: SidebarSessionGroup): boolean {
  if (isAgentTerminalContinuable(group.id)) return true;
  return group.sessions.some(s => s.terminals.length > 0);
}

export function groupSidebarSessions(
  sessions: SidebarSession[],
  groupBy: SidebarGroupBy,
  sortBy: SidebarSortKey = "createdAt",
  projectMap: Map<string, ProjectCardData>,
  repositories?: RepositoryGroups,
): SidebarSessionGroup[] {
  if (groupBy === "none") {
    const sorted = [...sessions].sort((a, b) => compareSidebarSessions(a, b, sortBy));
    return [{
      id: "__flat__",
      title: "全部会话",
      latestTime: sorted.length > 0 ? (sortBy === "updatedAt" ? sessionUpdatedTime(sorted[0]) : sessionCreatedTime(sorted[0])) : 0,
      sessions: sorted,
    }];
  }

  const groupsMap = new Map<string, SidebarSessionGroup>();

  for (const s of sessions) {
    let groupId: string;
    let groupTitle: string;

    const repository = groupBy === "project" && s.project_id ? repositories?.index.get(s.project_id) : undefined;
    if (groupBy === "project") {
      if (repository) {
        groupId = repository.id;
        groupTitle = repository.name;
      } else if (s.linked && s.project_id) {
        groupId = s.project_id;
        groupTitle = s.linked.project;
      } else if (s.project_id && projectMap.has(s.project_id)) {
        groupId = s.project_id;
        groupTitle = projectMap.get(s.project_id)!.name;
      } else if (s.project_id) {
        groupId = s.project_id;
        groupTitle = "未知项目";
      } else {
        groupId = "__unassigned_project__";
        groupTitle = "无项目";
      }
    } else {
      const rawAgent = s.agent as string;
      const agentKey = rawAgent === "claude" ? "claude_code" : rawAgent;
      if (agentKey && agentKey in AGENT_TOOL_LABELS) {
        groupId = agentKey;
        groupTitle = AGENT_TOOL_LABELS[agentKey as AgentTool];
      } else if (agentKey) {
        groupId = agentKey;
        groupTitle = agentKey;
      } else {
        groupId = "__unknown_agent__";
        groupTitle = "未知 AgentTool";
      }
    }

    let group = groupsMap.get(groupId);
    if (!group) {
      group = {
        id: groupId,
        title: groupTitle,
        ...(groupBy === "project" && !repository && s.linked && { device: s.linked }),
        latestTime: 0,
        sessions: [],
      };
      groupsMap.set(groupId, group);
    }
    group.sessions.push(s);
  }

  // 1. 分组内会话列表按配置的排序方式进行排序 (descending)
  for (const group of groupsMap.values()) {
    group.sessions.sort((a, b) => compareSidebarSessions(a, b, sortBy));
    group.latestTime = group.sessions.length > 0
      ? (sortBy === "updatedAt" ? sessionUpdatedTime(group.sessions[0]) : sessionCreatedTime(group.sessions[0]))
      : 0;
  }

  // 2. 项目和 AgentTool 分组按创建时间或最近更新排序；无项目/未知 AgentTool 固定沉底
  const groupsList = Array.from(groupsMap.values());

  if (groupBy === "project") {
    return groupsList.sort((a, b) => {
      const isUnassignedA = a.id === "__unassigned_project__";
      const isUnassignedB = b.id === "__unassigned_project__";
      if (isUnassignedA !== isUnassignedB) {
        return isUnassignedA ? 1 : -1;
      }
      const timeA = getProjectGroupTime(a, projectMap, sortBy);
      const timeB = getProjectGroupTime(b, projectMap, sortBy);
      if (timeB !== timeA) return timeB - timeA;
      return a.title.localeCompare(b.title, "zh-Hans");
    });
  } else {
    return groupsList.sort((a, b) => {
      const isUnknownA = a.id === "__unknown_agent__";
      const isUnknownB = b.id === "__unknown_agent__";
      if (isUnknownA !== isUnknownB) {
        return isUnknownA ? 1 : -1;
      }
      if (b.latestTime !== a.latestTime) {
        return b.latestTime - a.latestTime;
      }
      const canA = isAgentGroupContinuable(a);
      const canB = isAgentGroupContinuable(b);
      if (canA !== canB) {
        return canA ? -1 : 1;
      }
      return a.title.localeCompare(b.title, "zh-Hans");
    });
  }
}
