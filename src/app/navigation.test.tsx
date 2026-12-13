import { act, cleanup, fireEvent, render, renderHook, screen } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { api } from "../api";
import { prepareNavigation } from "./navigation";
import { clearReadResources } from "../hooks/readResource";
import { viewState } from "../hooks/useViewState";
import { clearProjectCardsCache } from "../features/projects/projectCardsCache";
import { clearWorkstreamDetailCache } from "../features/workstreams/workstreamDetailCache";
import { clearProjectSummaryCache } from "../features/projects/projectSummaryCache";
import { clearProjectDetailCache } from "../features/projects/projectDetailCache";
import TargetAppointmentSection from "../features/teams/TargetAppointmentSection";
import SessionSchedules from "../features/schedules/SessionSchedules";
import AgentHeartbeats from "../features/agents/AgentHeartbeats";
import SummaryDelegationStatus from "../features/sessions/SummaryDelegationStatus";
import { toolSessions, desktopAuthorization, clearAgentToolsCache } from "../features/agent-tools/agentToolsCache";
import ProjectsView from "../features/projects/ProjectsView";
import WorkstreamDetailView from "../features/workstreams/WorkstreamDetailView";
import SettingsView from "../features/settings/SettingsView";
import PackagesView from "../features/packages/PackagesView";
import TeamsRolesView from "../features/teams/TeamsRolesView";
import { sessionContextCache, sessionDetailCache } from "../features/sessions/sessionDetailCache";
import SessionPermissionsSection from "../features/sessions/SessionPermissionsSection";
import { DetailLayout, DetailPanelProvider } from "../components/DetailLayout";
import { useSessionFiles } from "../features/sessions/useSessionFiles";
import TerminalMailbox from "../features/sessions/TerminalMailbox";
import { setPackageCatalogCache } from "../features/packages/packageDetailCache";

vi.mock("./Router", () => ({ prepareRouteModule: vi.fn() }));
vi.mock("../api", () => ({ api: {
  getProjectDetail: vi.fn(), getProjectContextState: vi.fn(), listAgentHeartbeats: vi.fn(), listSessionSchedules: vi.fn(),
  getSessionTerminalStates: vi.fn(), latestSummaryDelegation: vi.fn(), listSessions: vi.fn(), desktopLaunchStatus: vi.fn(),
  getToolStatus: vi.fn(), listIngestSources: vi.fn(), getIngestionStatus: vi.fn(), getSessionCountsByTool: vi.fn(), getToolLatestActivities: vi.fn(),
  getSessionPermissions: vi.fn(), getSessionContext: vi.fn(), getSessionDetail: vi.fn(), getProjectFileRoots: vi.fn(), listProjectCards: vi.fn(), getDefaultTool: vi.fn(), getWorkstreamContext: vi.fn(), listTaskItems: vi.fn(), getWorkstreamContextState: vi.fn(),
  collaborationRoomGet: vi.fn(), collaborationCandidates: vi.fn(), getOperationStatus: vi.fn(), getExtractionSettings: vi.fn(), getWorkspaceSettings: vi.fn(), backgroundStatus: vi.fn().mockResolvedValue({ keep_running: true, start_on_login: false, login_configurable: true, development: false, version: "0.1.0", pid: 123 }),
  listPackages: vi.fn(), mailboxList: vi.fn(), listAgentTemplates: vi.fn(), listTeams: vi.fn(), listTeamAgents: vi.fn(), listAgentBoardProfiles: vi.fn(),
  listScheduleTemplates: vi.fn(), listWorkstreamCards: vi.fn(),
} }));
const pending = () => new Promise<never>(() => {});
const task = { id: "task", title: "统一首屏加载", description: "目标：稳定首屏。\n现状：已接入公共导航。", visibility: "normal" as const, created_at: "2026-11-08", updated_at: "2026-11-08" };

beforeEach(() => {
  cleanup(); vi.resetAllMocks(); clearReadResources(); clearProjectCardsCache(); clearWorkstreamDetailCache(); clearProjectSummaryCache(); viewState.clear(); localStorage.clear();
  sessionDetailCache.clear(); sessionContextCache.clear(); clearProjectDetailCache(); clearAgentToolsCache();
  vi.mocked(api.latestSummaryDelegation).mockResolvedValue(null);
  vi.mocked(api.listTeams).mockResolvedValue({ teams: [], unreadable_teams: [] });
  vi.mocked(api.listSessionSchedules).mockResolvedValue([]);
  vi.mocked(api.getSessionTerminalStates).mockImplementation(async ids => Object.fromEntries(ids.map(id => [id, { available: true, reason: null }])));
  setPackageCatalogCache(null);
  vi.mocked(api.getDefaultTool).mockResolvedValue(null);
  vi.mocked(api.getOperationStatus).mockResolvedValue([]);
  vi.mocked(api.listTeamAgents).mockResolvedValue([]);
  vi.mocked(api.listAgentBoardProfiles).mockResolvedValue([]);
  vi.mocked(api.getWorkstreamContext).mockResolvedValue({ workstream: task, projects: [] });
  vi.mocked(api.collaborationRoomGet).mockResolvedValue({ task_id: "task", title: task.title, room: null, run: null, members: [] });
  vi.mocked(api.collaborationCandidates).mockResolvedValue({ items: [], next_cursor: null });
  vi.mocked(api.listTaskItems).mockResolvedValue([{ id: "work", task_id: "task", revision: 1, title: "接入公共加载流程", description: "", details: [], created_at: "2026-11-08", updated_at: "2026-11-08" }]);
  vi.mocked(api.getWorkstreamContextState).mockResolvedValue({ summary: { items: [{ id: "summary", title: "首屏约定", description: "先预备，再切换。", details: [] }] } } as never);
});

it.each(["project", "workstream", "collaboration"])("prepares assigned names before the first %s frame", async page => {
  const kind = page === "project" ? "project_lead" : "task_lead";
  vi.mocked(api.getProjectDetail).mockResolvedValue({ project: { id: "target", name: "项目" } } as never);
  vi.mocked(api.listTeams).mockResolvedValue({ teams: [{ positions: [
    { id: "role", target_id: "target", kind, name: "负责审核", members: ["agent-id"], description: "", prompt: "" },
  ] }] } as never);
  vi.mocked(api.listTeamAgents).mockResolvedValue([{ id: "agent-id", name: "审核员" }] as never);
  await prepareNavigation(page === "project" ? { view: "project", projectId: "target" }
    : { view: "workstream", workstreamId: "target", entry: page === "collaboration" ? "collaboration" : undefined });
  vi.mocked(api.listTeams).mockImplementation(pending);
  vi.mocked(api.listTeamAgents).mockImplementation(pending);
  render(<TargetAppointmentSection kind={kind} targetId="target" navigate={vi.fn()} />);
  expect(screen.getByText("审核员")).toBeTruthy();
  expect(screen.queryByText("agent-id")).toBeNull();
});

it("prepares agent heartbeats without reading unrelated project seats or blocking on terminal availability", async () => {
  vi.mocked(api.getProjectDetail).mockResolvedValue({ project: { id: "p", name: "档案" },
    agent: { id: "iris", workspace_path_id: "archive" }, sessions: [{ id: "s", workspace_path_id: "archive" }] } as never);
  vi.mocked(api.getSessionTerminalStates).mockImplementation(pending);
  vi.mocked(api.listAgentHeartbeats).mockResolvedValue([]);
  await prepareNavigation({ view: "project", projectId: "p", entry: "agent" });
  expect(api.listTeams).not.toHaveBeenCalled();
  expect(api.getSessionTerminalStates).toHaveBeenCalledWith(["s"]);
  vi.mocked(api.listAgentHeartbeats).mockImplementation(pending);
  render(<AgentHeartbeats agentId="iris" archived={false} sessions={[]} />);
  expect(screen.getByText("尚未设置心跳。")).toBeTruthy();
});

it.each(["session", "terminal"])("prepares %s schedules and preserves the first available action", async page => {
  vi.mocked(api.getSessionDetail).mockResolvedValue({ session: { id: "s", agent: "codex" } } as never);
  await prepareNavigation(page === "session" ? { view: "session", sessionId: "s" }
    : { view: "terminal", terminalId: "t", initialSessionId: "s" });
  vi.mocked(api.listSessionSchedules).mockImplementation(pending);
  vi.mocked(api.getSessionTerminalStates).mockImplementation(pending);
  render(<SessionSchedules sessionId="s" />);
  expect(screen.getByText(/点击「＋」新建/)).toBeTruthy();
  expect(screen.getByRole("button", { name: "新建指令" })).toHaveProperty("disabled", false);
});

it("keeps hidden panels and non-terminal sessions out of first-frame preparation", async () => {
  viewState.set("details.project.panel", false);
  viewState.set("details.session:reading.files", true);
  vi.mocked(api.getProjectDetail).mockResolvedValue({ project: { id: "p", name: "项目" } } as never);
  vi.mocked(api.getSessionDetail).mockResolvedValue({ session: { id: "s", agent: "dsh" } } as never);
  await prepareNavigation({ view: "project", projectId: "p" });
  await prepareNavigation({ view: "session", sessionId: "s" });
  await prepareNavigation({ view: "terminal", terminalId: "t", initialSessionId: "reading" });
  expect(api.listTeams).not.toHaveBeenCalled();
  expect(api.listSessionSchedules).not.toHaveBeenCalled();
});

it("has the summary receipt ready when opening the task", async () => {
  vi.mocked(api.latestSummaryDelegation).mockResolvedValue({ title: "复核", state: "saved", message_id: "m" } as never);
  await prepareNavigation({ view: "workstream", workstreamId: "task" });
  vi.mocked(api.latestSummaryDelegation).mockImplementation(pending);
  render(<SummaryDelegationStatus kind="task" id="task" onSaved={vi.fn()} />);
  expect(screen.getByText(/摘要已保存/)).toBeTruthy();
});

it("prepares the selected tool's authorization and session list only for its detail page", async () => {
  vi.mocked(api.getToolStatus).mockResolvedValue({} as never);
  vi.mocked(api.listIngestSources).mockResolvedValue([]);
  vi.mocked(api.getIngestionStatus).mockResolvedValue({} as never);
  vi.mocked(api.getSessionCountsByTool).mockResolvedValue({});
  vi.mocked(api.getToolLatestActivities).mockResolvedValue({});
  vi.mocked(api.listSessions).mockResolvedValue([{ id: "s" }] as never);
  vi.mocked(api.desktopLaunchStatus).mockResolvedValue({ supported: true, enabled: true, connected: true });
  await prepareNavigation({ view: "agent-tools" });
  expect(api.listSessions).not.toHaveBeenCalled();
  await prepareNavigation({ view: "agent-tools", agent: "codex" });
  expect(toolSessions.get("codex")?.[0].id).toBe("s");
  expect(desktopAuthorization.get("codex")?.connected).toBe(true);
  expect(api.listSessions).toHaveBeenCalledWith(undefined, "codex");
  expect(api.listPackages).not.toHaveBeenCalled();
});

it("renders expanded permissions on the first frame of each session while refresh is pending", async () => {
  localStorage.setItem("noending.view.details.session.sections.session-permissions", "true");
  vi.mocked(api.getSessionDetail).mockImplementation(async id => ({
    session: { id, title: id, agent: "codex" },
  } as never));
  const reads = new Set<string>();
  vi.mocked(api.getSessionPermissions).mockImplementation(async id => {
    if (reads.has(id)) return pending();
    reads.add(id);
    return { session_id: id, agent_id: "agent-" + id, project_id: null, history_scope: "self",
      project_name: null, task_execution: true, positions: [] };
  });
  for (const entry of [undefined, "conversation"] as const) {
    const sessionId = entry ?? "overview";
    await prepareNavigation({ view: "session", sessionId, entry });
    const view = render(<DetailPanelProvider kind="session">
      <DetailLayout panel={<SessionPermissionsSection detail={sessionDetailCache.get(sessionId)!} navigate={vi.fn()} />}>正文</DetailLayout>
    </DetailPanelProvider>);
    expect(screen.getByText("agent-" + sessionId)).toBeTruthy();
    expect(screen.queryByText("正在读取会话权限…")).toBeNull();
    view.unmount();
  }
});

it("allows navigation and retries when the initial permission read fails", async () => {
  viewState.set("details.session.sections.session-permissions", true);
  vi.mocked(api.getSessionDetail).mockResolvedValue({ session: { id: "retry", agent: "codex" } } as never);
  vi.mocked(api.getSessionPermissions).mockRejectedValueOnce(new Error("暂不可用")).mockResolvedValue({
    session_id: "retry", agent_id: "recovered", project_id: null, history_scope: "self", project_name: null, task_execution: true, positions: [],
  });
  await prepareNavigation({ view: "session", sessionId: "retry" });
  expect(api.getSessionPermissions).toHaveBeenCalledTimes(1);
  render(<DetailPanelProvider kind="session">
    <DetailLayout panel={<SessionPermissionsSection detail={sessionDetailCache.get("retry")!} navigate={vi.fn()} />}>正文</DetailLayout>
  </DetailPanelProvider>);
  expect(await screen.findByText("recovered")).toBeTruthy();
});

it("skips permission preloads for a collapsed section, closed panel or active file view", async () => {
  vi.mocked(api.getSessionDetail).mockImplementation(async id => ({ session: { id, agent: "codex" } } as never));
  await prepareNavigation({ view: "session", sessionId: "collapsed" });
  viewState.set("details.session.sections.session-permissions", true);
  viewState.set("details.session.panel", false);
  await prepareNavigation({ view: "session", sessionId: "closed" });
  viewState.set("details.session.panel", true);
  viewState.set("details.session:reading.files", true);
  await prepareNavigation({ view: "session", sessionId: "reading" });
  expect(api.getSessionPermissions).not.toHaveBeenCalled();
});

it("prepares file tabs before switching sessions and isolates each session’s reader", async () => {
  vi.mocked(api.getSessionDetail).mockImplementation(async id => ({
    session: { id, title: id, agent: "codex" }, workspace_path: { project_id: id === "third" ? "other" : "shared" },
  } as never));
  vi.mocked(api.getProjectFileRoots).mockImplementation(async id => ({ project: { id }, workspace_paths: [] } as never));
  for (const [sessionId, projectId] of [["first", "shared"], ["second", "shared"], ["third", "other"]]) {
    await prepareNavigation({ view: "session", sessionId, entry: "conversation" });
    vi.mocked(api.getProjectFileRoots).mockImplementationOnce(pending);
    const view = renderHook(() => useSessionFiles(sessionId, projectId, null));
    expect(view.result.current?.project.project.id).toBe(projectId);
    expect(view.result.current?.scopeKey).toBe("session:" + sessionId);
    view.unmount();
  }
});

it("opens the package frame without waiting for directory discovery and shows a delayed loading state", async () => {
  let finish!: (inventory: Awaited<ReturnType<typeof api.listPackages>>) => void;
  vi.mocked(api.listPackages).mockImplementation(() => new Promise(resolve => { finish = resolve; }));
  expect(prepareNavigation({ view: "packages" })).toEqual({ view: "packages" });
  render(<PackagesView navigate={vi.fn()} />);
  expect(screen.getByRole("heading", { name: "插件包" })).toBeTruthy();
  expect(screen.queryByText("没有可管理的插件包。")).toBeNull();
  await screen.findByRole("status", { name: "正在读取列表" });
  await act(async () => { finish({ packages: [], warnings: [] }); });
  expect(screen.getByText("没有可管理的插件包。")).toBeTruthy();
  expect(screen.queryByRole("status", { name: "正在读取列表" })).toBeNull();
});
afterEach(cleanup);

it("renders a cold project board with real content on its first commit while background reads remain pending", async () => {
  vi.mocked(api.listProjectCards).mockResolvedValue([{ id: "p", name: "首帧可见项目", name_customized: false, visibility: "normal", kind: "single_directory", path_count: 1, missing_path_count: 0, workstream_count: 0, session_count: 0, representative_paths: [], search_paths: [], last_activity_at: null, updated_at: "2026-11-08" }]);
  await prepareNavigation({ view: "projects" });
  vi.mocked(api.listProjectCards).mockImplementation(pending);
  render(<ProjectsView navigate={vi.fn()} />);
  expect(screen.getByText("首帧可见项目")).toBeTruthy();
  expect(screen.getByText("共 1 项")).toBeTruthy();
  expect(screen.getByRole("button", { name: "新增项目" })).toHaveProperty("disabled", false);
  expect(screen.queryByRole("status", { name: "正在读取列表" })).toBeNull();
});

it("prepares the agent template board without reading inactive team tabs", async () => {
  vi.mocked(api.listAgentTemplates).mockResolvedValue({
    templates: [{ id: "template", revision: "version", name: "通用审阅",
      documents: { agents: null, soul: null, heartbeat: null, intro: null, user: null } }],
    unreadable_templates: [],
  });
  await prepareNavigation({ view: "team-roles", tab: "agent-templates" });
  expect(api.listTeams).not.toHaveBeenCalled();
  expect(api.listTeamAgents).not.toHaveBeenCalled();
  expect(api.listScheduleTemplates).not.toHaveBeenCalled();
  vi.mocked(api.listAgentTemplates).mockImplementation(pending);
  render(<TeamsRolesView tab="agent-templates" navigate={vi.fn()} />);
  expect(screen.getByRole("heading", { name: "团队与模板" })).toBeTruthy();
  expect(screen.getByRole("button", { name: "通用审阅" })).toBeTruthy();
  expect(screen.queryByRole("status", { name: "正在读取列表" })).toBeNull();
});

it("preloads instruction templates under the team board without reading tasks or other tabs", async () => {
  vi.mocked(api.listScheduleTemplates).mockResolvedValue([
    { id: "template", definition: { name: "每日回顾", description: "整理今天的进展", frequency: { kind: "daily", time: "17:00" } } },
  ]);
  await prepareNavigation({ view: "team-roles", tab: "schedule-templates" });
  expect(api.listTeams).not.toHaveBeenCalled();
  expect(api.listAgentTemplates).not.toHaveBeenCalled();
  expect(api.listWorkstreamCards).not.toHaveBeenCalled();
  vi.mocked(api.listScheduleTemplates).mockImplementation(pending);
  render(<TeamsRolesView tab="schedule-templates" navigate={vi.fn()} />);
  expect(screen.getByRole("button", { name: "指令模板", pressed: true })).toBeTruthy();
  expect(screen.getByRole("button", { name: "每日回顾" })).toBeTruthy();
});

it("prepares task items, summary controls and the collaboration status for the first task detail frame", async () => {
  await prepareNavigation({ view: "workstream", workstreamId: "task" });
  vi.mocked(api.getWorkstreamContext).mockImplementation(pending);
  vi.mocked(api.listTaskItems).mockImplementation(pending);
  vi.mocked(api.getWorkstreamContextState).mockImplementation(pending);
  vi.mocked(api.collaborationRoomGet).mockImplementation(pending);
  render(<WorkstreamDetailView workstreamId="task" navigate={vi.fn()} goBack={vi.fn()} />);
  expect(screen.getByRole("heading", { name: "接入公共加载流程" })).toBeTruthy();
  expect(screen.getByRole("heading", { name: "首屏约定" })).toBeTruthy();
  expect(screen.getByRole("button", { name: "复制摘要" })).toBeTruthy();
  expect(screen.getByRole("button", { name: "新增事项" })).toHaveProperty("disabled", false);
  expect(screen.getByRole("group", { name: "本次协作" })).toBeTruthy();
});

it("keeps auxiliary read failures recoverable inside the destination rather than preventing navigation", async () => {
  vi.mocked(api.getWorkstreamContextState).mockRejectedValue(new Error("摘要暂不可读"));
  await expect(prepareNavigation({ view: "workstream", workstreamId: "task" })).resolves.toMatchObject({ view: "workstream", workstreamId: "task" });
  render(<WorkstreamDetailView workstreamId="task" navigate={vi.fn()} goBack={vi.fn()} />);
  expect(screen.getByRole("heading", { name: "任务描述" })).toBeTruthy();
  const retry = await screen.findByRole("button", { name: "重试读取" });
  expect(screen.getByRole("heading", { name: "接入公共加载流程" })).toBeTruthy();
  vi.mocked(api.getWorkstreamContextState).mockResolvedValue({ summary: { items: [{ id: "summary", title: "恢复读取的摘要", description: "", details: [] }] } } as never);
  fireEvent.click(retry);
  await screen.findByRole("heading", { name: "恢复读取的摘要" });
});

it("renders prepared settings immediately and retains their controls during revalidation", async () => {
  vi.mocked(api.getExtractionSettings).mockResolvedValue({ tool: "none", runtime: { model: null, provider: null, effort: null } });
  vi.mocked(api.getWorkspaceSettings).mockResolvedValue({ noending_home: "/tmp/isolated", pending_home: null, restart_required: false, db_path: "/tmp/isolated/noending.db", home_source: "default_home" });
  await prepareNavigation({ view: "settings" });
  vi.mocked(api.getExtractionSettings).mockImplementation(pending);
  vi.mocked(api.getWorkspaceSettings).mockImplementation(pending);
  render(<SettingsView />);
  expect(screen.getByText("/tmp/isolated/noending.db")).toBeTruthy();
  expect(screen.getByRole("button", { name: "更改位置…" })).toBeTruthy();
  expect(screen.getByRole("button", { name: /停用后台提取/ })).toBeTruthy();
  expect(screen.queryByText("正在读取存储配置…")).toBeNull();
});

it("prepares the unread count before opening a bound terminal", async () => {
  vi.mocked(api.mailboxList).mockResolvedValue({ items: [], total: 0, unread: 0, next_cursor: null });
  await prepareNavigation({ view: "terminal", terminalId: "t", initialSessionId: "s" });
  vi.mocked(api.mailboxList).mockImplementation(pending);
  await act(async () => {
    render(<TerminalMailbox terminalId="t" sessionId="s" notification={null} error="" refresh={vi.fn()} navigate={vi.fn()} />);
  });
  expect(screen.getByRole("heading", { name: "信箱（0）" })).toBeTruthy();
  expect(screen.getByText("暂无未读来信")).toBeTruthy();
});
