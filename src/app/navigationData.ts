import { scheduleTemplates, sessionSchedules } from "../features/schedules/resources";
import { agentTemplateCatalog } from "../features/agents/agentTemplates";
import { overviewTasks } from "../features/overview/resources";
import { ideasResource } from "../features/ideas/resources";
import { api } from "../api";
import { sessionDetailCache } from "../features/sessions/sessionDetailCache";
import { prepareSessionFiles } from "../features/sessions/useSessionFiles";
import { sessionDisplayTitle } from "../features/sessions/sessionDisplay";
import { projectDetailCache } from "../features/projects/projectDetailCache";

import { sessionPages } from "../features/sessions/sessionNavigation";
import type { Route } from "./routes";
import { isRemovedRoute, removedTargets } from "./removedTargets";
import { preloadAgentToolsCache, toolSessions, desktopAuthorization } from "../features/agent-tools/agentToolsCache";
import { agentBoardProfilesResource, projectCardsCache } from "../features/projects/projectCardsCache";
import { workstreamCardsCache } from "../features/workstreams/useWorkstreamCards";
import { sessionsCache } from "../features/sessions/sessionsCache";
import { skillDetailCache, skillProjectsCache, setSkillProjectsCache } from "../features/skills/skillDetailCache";
import { packageDetailCache } from "../features/packages/packageDetailCache";
import { taskOverview } from "../features/workstreams/taskSpace";
import { mailboxes } from "../features/sessions/mailboxResources";
import { liveTerminals } from "../features/sessions/terminalCache";
import { workspaceSettingsResource } from "../features/settings/settingsResources";
import { viewState } from "../hooks/useViewState";
import { prepareOperationStatus } from "../hooks/useOperationState";
import { sectionExpanded, showsDetailPanel } from "../components/detailPreferences";
import { capsOf } from "../features/sessions/sessionFormats";
import { warmTerminalResumeStates } from "../features/sessions/useTerminalResumeStates";
import type { ProjectDetailData, SessionDetail } from "../types";

function prepareSchedules(sessionId: string) {
  if (!sectionExpanded("session", "schedules")) return;
  warmTerminalResumeStates([sessionId]);
  return sessionSchedules.ensure(sessionId);
}

function prepareSession(detail: SessionDetail, conversation: boolean) {
  const files = prepareSessionFiles(detail);
  const { session } = detail;
  const schedules = !conversation && !session.archived_at && capsOf(session.agent, session.source_kind).terminal
    ? prepareSchedules(session.id) : undefined;
  return files || schedules ? Promise.allSettled([files, schedules]) : undefined;
}

export function prepareNavigationData(route: Route): Route | Promise<Route> {
  if (route.view === "idea" || (route.view === "templates" && route.tab === "ideas")) {
    const pending = ideasResource.ensure("catalog");
    return pending ? pending.then(() => route) : route;
  }
  if (route.view === "projects" && projectCardsCache.cards === null) {
    return api.listProjectCards().then(cards => {
      projectCardsCache.cards = cards.filter(card => !removedTargets.projects.has(card.id));
      return route;
    });
  }
  if (route.view === "schedule-template" || (route.view === "templates" && route.tab === "schedule-templates")) {
    const pending = scheduleTemplates.ensure("catalog");
    return pending ? pending.then(() => route) : route;
  }
  if (route.view === "workstreams" && workstreamCardsCache.cards === null) {
    return api.listWorkstreamCards().then(cards => {
      workstreamCardsCache.cards = cards.filter(card => !removedTargets.workstreams.has(card.id));
      return route;
    });
  }
  if (route.view === "sessions" && (route.scope === "archived" ? sessionsCache.archivedSessions : sessionsCache.normalSessions) === null) {
    return Promise.all([
      route.scope === "archived" ? api.listSessions(undefined, undefined, "archived") : api.listSessions(),
      api.listProjects(),
    ]).then(([sessions, projects]) => {
      const rows = sessions.filter(session => !removedTargets.sessions.has(session.id));
      if (route.scope === "archived") sessionsCache.archivedSessions = rows;
      else sessionsCache.normalSessions = rows;
      sessionsCache.projects = projects.filter(project => !removedTargets.projects.has(project.id));
      return route;
    });
  }
  if (route.view === "agent-tools") {
    const pending = preloadAgentToolsCache();
    return pending ? pending.then(() => route) : route;
  }
  if (route.view === "session") {
    const detail = sessionDetailCache.get(route.sessionId);
    const cached = detail?.session;
    const remembered = sessionPages.get(route.sessionId);
    const seed = remembered && (remembered.view === "session" || remembered.view === "terminal") ? remembered : undefined;
    const initialTitle = route.initialTitle || (cached ? sessionDisplayTitle(cached.title) : seed?.initialTitle);
    const initialTool = route.initialTool ?? cached?.agent ?? seed?.initialTool;
    if (detail) {
      const next = { ...route, initialTitle, initialTool };
      return prepareSession(detail, route.entry === "conversation")?.then(() => next) ?? next;
    }
    return api.getSessionDetail(route.sessionId).then(async detail => {
      if (!isRemovedRoute(route)) {
        sessionDetailCache.set(route.sessionId, detail);
        await prepareSession(detail, route.entry === "conversation");
      }
      return { ...route, initialTitle: sessionDisplayTitle(detail.session.title), initialTool: detail.session.agent };
    });
  }
  if (route.view === "workstream") {
    const ready = () => ({...route, initialTitle: taskOverview.get(route.workstreamId)?.title ?? route.initialTitle});
    const pending = taskOverview.ensure(route.workstreamId);
    return pending ? pending.then(ready) : ready();
  }
  if (route.view === "project") {
    const ready = (detail: ProjectDetailData, initialTitle = detail.project.name) => {
      return { ...route, initialTitle, ...(detail.agent && { fromAgents: true }) };
    };
    const cached = projectDetailCache.get(route.projectId);
    if (cached) return ready(cached, route.initialTitle);
    return api.getProjectDetail(route.projectId).then(detail => {
      if (!isRemovedRoute(route)) projectDetailCache.set(route.projectId, detail);
      return ready(detail);
    });
  }
  if (route.view === "skill" && !skillDetailCache.has(route.resourceId)) {
    return api.getSkillDetail(route.resourceId).then(detail => {
      if (!detail) throw new Error("技能已移除或来源已变化");
      if (!isRemovedRoute(route)) skillDetailCache.set(route.resourceId, detail);
      return route;
    });
  }
  if (route.view === "package" && !packageDetailCache.has(route.packageId)) {
    return api.getPackageDetail(route.packageId).then(detail => {
      if (!detail) throw new Error("插件包已移除或来源已变化");
      if (!isRemovedRoute(route)) packageDetailCache.set(route.packageId, detail);
      return route;
    });
  }
  return route;
}

/** 只预备首屏轻量读取；不额外预取历史消息、技能/插件包目录或 AgentTool 运行配置。
 * 辅助读取失败时允许打开页面，由对应卡片重新读取并提供错误、重试入口。
 */
export function prepareSupportingData(route: Route): Promise<void> | undefined {
  const reads: Promise<unknown>[] = [];
  const add = (read: Promise<unknown> | undefined) => { if (read) reads.push(read); };
  if (["session", "workstream", "project", "agent-tools"].includes(route.view)) add(prepareOperationStatus());
  if (route.view === "agent-tools" && route.agent) {
    add(desktopAuthorization.ensure(route.agent));
    if (sectionExpanded("agent", "sessions")) add(toolSessions.ensure(route.agent));
  }
  if (route.view === "overview") {
    add(overviewTasks.ensure("tasks"));
    add(ideasResource.ensure("catalog"));
  }
  if (route.view === "session" && route.entry !== "conversation") {
    add(mailboxes.all.ensure(route.sessionId));
  }
  if (route.view === "terminal") {
    const snapshot = liveTerminals.get(route.terminalId)?.snapshot;
    const sessionId = snapshot ? snapshot.session_id : route.initialSessionId;
    if (sessionId) {
      add(mailboxes.unread.ensure(sessionId));
      if (showsDetailPanel("session", `session:${sessionId}`) && !sessionDetailCache.get(sessionId)?.session.archived_at) {
        add(prepareSchedules(sessionId));
      }
    }
  }
  if (route.view === "skills") {
    if (skillProjectsCache === null) add(Promise.resolve().then(() => api.listProjects()).then(setSkillProjectsCache));
    const filter = viewState.get(`skills.${route.projectId ?? ""}.project`) ?? route.projectId;
    if (typeof filter === "string" && filter && filter !== "user" && !projectDetailCache.has(filter)) {
      add(Promise.resolve().then(() => api.getProjectDetail(filter)).then(detail => {
        if (!removedTargets.projects.has(filter)) projectDetailCache.set(filter, detail);
      }));
    }
  }
  if (route.view === "settings") {
    add(workspaceSettingsResource.ensure("settings"));
  }
  if (route.view === "projects" && route.agentOnly) {
    add(agentBoardProfilesResource.ensure("agents"));
  }
  if (route.view === "agent-template" || (route.view === "templates" && route.tab === "agent-templates")) {
    add(agentTemplateCatalog.ensure("catalog"));
  }
  return reads.length ? Promise.allSettled(reads).then(() => {}) : undefined;
}
