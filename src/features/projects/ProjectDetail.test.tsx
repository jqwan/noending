import { notifyDataChanged } from "../../app/routes";
import { clearReadResources } from "../../hooks/readResource";
import { refreshOperationStatus } from "../../hooks/useOperationState";
import { viewState } from "../../hooks/useViewState";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import ProjectDetail from "./ProjectDetail";
import { clearProjectDetailCache } from "./projectDetailCache";
import SkillScopeConfig from "../skills/SkillScopeConfig";
import { api } from "../../api";
import type { AgentHeartbeat, SkillInventory, ProjectDetailData, OperationStatus, Team, TeamPosition } from "../../types";

vi.mock("../../api", () => ({
  api: {
    getExtractionSettings: vi.fn(),
    latestSummaryDelegation: vi.fn(),
    getOperationStatus: vi.fn().mockResolvedValue([]),
    getSessionTerminalStates: vi.fn(),
    getProjectDetail: vi.fn(),
    mailboxSend: vi.fn(),
    setProjectFilePermissions: vi.fn(),
    listProjectFiles: vi.fn(),
    readProjectFile: vi.fn(),
    refreshProjectPaths: vi.fn(),
    openPath: vi.fn(),
    listSkills: vi.fn().mockResolvedValue({ resources: [], locations: [], warnings: [] }),
    listSkillCatalog: vi.fn().mockResolvedValue({ resources: [], locations: [], warnings: [] }),
    enableSkillProjects: vi.fn(),
    disableSkillProjects: vi.fn(),
    listProjectCards: vi.fn(),
    listTeams: vi.fn(),
    listTeamAgents: vi.fn(),
    changeTeam: vi.fn(),
    listSessions: vi.fn(),
    sendSummaryDelegation: vi.fn(),
    createWorkstream: vi.fn(),
    renameProject: vi.fn(),
    cleanMissingProjectPaths: vi.fn(),
    getProjectContextState: vi.fn(),
    updateProjectContext: vi.fn(),
    regenerateProjectContext: vi.fn(),
    getToolStatus: vi.fn(),
    continueSessionDesktop: vi.fn(),
    updateAgentProfile: vi.fn(),
    listAgentTemplates: vi.fn(),
    prepareAgentFiles: vi.fn(),
    listAgentHeartbeats: vi.fn(),
    saveSessionSchedule: vi.fn(),
    setSessionScheduleEnabled: vi.fn(),
    archiveProject: vi.fn(),
    deleteProjectPermanently: vi.fn(),
  },
}));

const navigate = vi.fn();

it("keeps project skills visible on return and after a failed fresh read", async () => {
  const inventory: SkillInventory = {
    locations: [{ id: "shared", agent: null, scope: "project", path: "/project/.agents/skills", label: "共享 Skills" }],
    resources: [{ id: "review", name: "review", description: "", path: "/home/skills/review", registered: true, locations: ["shared"], entry_paths: ["/project/.agents/skills/review"], entry_links: [true], revision: "r1", error: null }],
    warnings: [],
  };
  vi.mocked(api.listSkills).mockResolvedValue(inventory);
  vi.mocked(api.listSkillCatalog).mockResolvedValue(inventory);
  const first = render(<SkillScopeConfig projectId="p1" navigate={navigate} />);
  await screen.findByRole("button", { name: "review" });
  first.unmount();
  vi.mocked(api.listSkills).mockRejectedValue(new Error("技能读取失败"));
  render(<SkillScopeConfig projectId="p1" navigate={navigate} />);
  expect(screen.getByRole("button", { name: "review" })).toBeTruthy();
  expect((await screen.findByRole("alert")).textContent).toContain("技能读取失败");
  expect(screen.getByRole("button", { name: "review" })).toBeTruthy();
});

beforeEach(() => {
  localStorage.clear();
  viewState.clear();
  clearReadResources();
  vi.mocked(api.latestSummaryDelegation).mockResolvedValue(null);
  vi.mocked(api.getExtractionSettings).mockResolvedValue({ tool: "codex", runtime: { model: null, effort: null, provider: null } });
  clearProjectDetailCache();
  navigate.mockReset();
  vi.mocked(api.getOperationStatus).mockReset().mockResolvedValue([]);
  vi.mocked(api.getSessionTerminalStates).mockReset().mockImplementation(async ids => Object.fromEntries(
    ids.map(id => [id, { available: true, reason: null }]),
  ));
  vi.mocked(api.listSkills).mockReset().mockResolvedValue({ resources: [], locations: [], warnings: [] });
  vi.mocked(api.listSkillCatalog).mockReset().mockResolvedValue({ resources: [], locations: [], warnings: [] });
  vi.mocked(api.getProjectContextState).mockReset().mockResolvedValue({project_id: "p1", summary: null, context_revision: 0, updated_at: null, pending: true, pending_sessions: 1, pending_session_summaries: 1, freshness: { refreshed_at: null, pending_messages: 0, history_rewritten_sessions: 0, unknown_coverage_sessions: 0, summary_changed_sessions: 0, scope_changed: false, pending: false },});
  vi.mocked(api.updateProjectContext).mockReset();
  vi.mocked(api.regenerateProjectContext).mockReset();
  vi.mocked(api.getProjectDetail).mockReset();
  vi.mocked(api.listProjectFiles).mockReset();
  vi.mocked(api.readProjectFile).mockReset();
  vi.mocked(api.refreshProjectPaths).mockReset().mockResolvedValue({ refreshed: false, moved_to: null, failed: 0 });
  vi.mocked(api.updateAgentProfile).mockReset();
  vi.mocked(api.listAgentTemplates).mockReset().mockResolvedValue({ templates: [], unreadable_templates: [] });
  vi.mocked(api.prepareAgentFiles).mockReset();
  vi.mocked(api.listAgentHeartbeats).mockReset().mockResolvedValue([]);
  vi.mocked(api.saveSessionSchedule).mockReset();
  vi.mocked(api.setSessionScheduleEnabled).mockReset();
  vi.mocked(api.archiveProject).mockReset();
  vi.mocked(api.deleteProjectPermanently).mockReset();
  vi.mocked(api.listProjectCards).mockReset().mockResolvedValue([]);
  vi.mocked(api.listTeams).mockReset().mockResolvedValue({ teams: [], unreadable_teams: [] });
  vi.mocked(api.listTeamAgents).mockReset().mockResolvedValue([]);
  vi.mocked(api.changeTeam).mockReset();
  vi.mocked(api.createWorkstream).mockReset();
  vi.mocked(api.cleanMissingProjectPaths).mockReset();
  vi.mocked(api.getToolStatus).mockResolvedValue({
    codex: {
      name: "codex",
      detected: true,
      executable: "/bin/codex",
      version: "1.0.0",
      terminal_cli: true,
      launch_enabled: true,
      desktop_app: "Codex",
      desktop_app_present: true,
    },
  });
  vi.mocked(api.continueSessionDesktop).mockResolvedValue({
    uri: "vscode://...",
    note: "已在桌面应用中打开",
  });
});

afterEach(cleanup);

it("edits project lead duties, assigns one agent and clears the same seat", async () => {
  const seat: TeamPosition = {
    id: "project-lead", kind: "project_lead", target_id: "p1", name: "Test Project", revision: "1",
    description: "", prompt: "", members: [],
  };
  let team: Team = {
    id: "release", name: "发布组", revision: "1", description: "", guidelines: "", member_ids: ["other"],
    positions: [{ ...seat, id: "other-lead", target_id: "p2", name: "其他项目", members: ["other"] }, seat],
  };
  vi.mocked(api.listTeams).mockImplementation(async () => ({ teams: [team], unreadable_teams: [] }));
  vi.mocked(api.listTeamAgents).mockResolvedValue([
    { id: "one", name: "小诺", project_id: "a1", archived: false },
    { id: "two", name: "小安", project_id: "a2", archived: false },
  ]);
  vi.mocked(api.changeTeam).mockImplementation(async (version, edit) => {
    if (edit.action !== "appoint" && edit.action !== "dismiss" && edit.action !== "update_position") throw Error("预期更新负责人");
    const update = edit.action === "update_position" ? edit.input : { members: edit.action === "appoint" ? [edit.agent_id] : [] };
    team = {
      ...team, revision: String(Number(version.revision) + 1),
      positions: team.positions.map(position => position.id === edit.position_id ? { ...position, ...update } : position),
    };
    return team;
  });
  vi.mocked(api.getProjectDetail).mockResolvedValue(mockDetail());
  render(<ProjectDetail projectId="p1" navigate={navigate} />);
  const list = within(await screen.findByRole("region", { name: "项目负责人席位" }));
  expect(list.getByText("空缺")).toBeTruthy();
  expect(list.queryByText("其他项目")).toBeNull();

  const projectGrant = within(screen.getByRole("region", { name: "权限配置" })).getByRole("checkbox");
  fireEvent.click(list.getByRole("button", { name: "配置 Test Project 的档案权限（未开启）" }));
  const permissions = within(screen.getByRole("dialog", { name: "权限配置" }));
  expect(permissions.getByText("项目负责人 · Test Project")).toBeTruthy();
  fireEvent.click(permissions.getByRole("checkbox", { name: "NoEnding 档案权限" }));
  expect(projectGrant).toHaveProperty("checked", false);
  fireEvent.click(permissions.getByRole("button", { name: "取消" }));
  expect(api.changeTeam).not.toHaveBeenCalled();
  expect(api.setProjectFilePermissions).not.toHaveBeenCalled();

  fireEvent.click(list.getByRole("button", { name: "编辑职位 Test Project" }));
  const editor = within(screen.getByRole("dialog", { name: "编辑职位" }));
  expect(editor.getByRole("textbox", { name: "职位名称" })).toHaveProperty("readOnly", true);
  fireEvent.change(editor.getByRole("textbox", { name: "简介（可选）" }), { target: { value: "复核项目交付" } });
  fireEvent.click(editor.getByRole("button", { name: "保存职位" }));
  await list.findByText("复核项目交付");
  expect(api.changeTeam).toHaveBeenLastCalledWith({ id: team.id, revision: "1" }, {
    action: "update_position", position_id: seat.id, input: { name: seat.name, description: "复核项目交付", prompt: "" },
  });

  const appoint = list.getByRole("button", { name: "任命智能体到 Test Project" });
  fireEvent.click(appoint);
  fireEvent.click(await screen.findByRole("radio", { name: "小诺" }));
  fireEvent.click(screen.getByRole("radio", { name: "小安" }));
  expect(screen.getByRole("radio", { name: "小诺", checked: false })).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: "确认任命" }));
  await list.findByText("小安");
  expect(api.changeTeam).toHaveBeenLastCalledWith({ id: team.id, revision: "2" }, {
    action: "appoint", position_id: seat.id, agent_id: "two",
  });

  expect(list.queryByRole("button", { name: "任命智能体到 Test Project" })).toBeNull();
  fireEvent.click(list.getByRole("button", { name: "罢免 Test Project 的现任智能体" }));
  fireEvent.click(screen.getByRole("button", { name: "确认罢免" }));
  await list.findByText("空缺");
  expect(api.changeTeam).toHaveBeenLastCalledWith({ id: team.id, revision: "3" }, {
    action: "dismiss", position_id: seat.id, agent_id: "two",
  });
});

function mockDetail(): ProjectDetailData {
  return {
    kind: "git",
    project: {
      id: "p1",
      name: "Test Project",
      git_id: "git-1",
      name_customized: false, visibility: "normal",
      created_at: "2026-10-01T00:00:00Z",
      updated_at: "2026-10-01T00:00:00Z",
    },
    workspace_paths: [
      {
        id: "wp-linked",
        canonical_path: "/a/linked/worktree",
        project_id: "p1",
        git_state: "detected",
        git_kind: "linked",
        exists: true,
      },
      {
        id: "wp-main",
        canonical_path: "/z/main/worktree",
        project_id: "p1",
        git_state: "detected",
        git_kind: "main",
        exists: true,
      },
    ],
    workstreams: [],
    sessions: [
      {
        id: "s1",
        agent: "codex",
        root_native_session_id: "root-1",
        title: "Session 1",
        cwd: "/z/main/worktree",
        project_id: "p1",
        workspace_path_id: "wp-main",
        started_at: "2026-10-01T00:00:00Z",
        last_activity_at: "2026-10-01T01:00:00Z",
        last_conversation_at: null,
        archived_at: null,
        source_kind: "codex_rollout",
        latest_message_seq: 1,
      },
    ],
    remote_url: null,
  };
}

function agentProject(): ProjectDetailData & { agent: NonNullable<ProjectDetailData["agent"]> } {
  const detail = mockDetail();
  return { ...detail, sessions: [...detail.sessions, {
    ...detail.sessions[0], id: "archive-session", title: "档案会话", workspace_path_id: "wp-linked",
    cwd: "/a/linked/worktree",
  }], agent: {
    id: "archive-id",
    agents: { content: "默认运行指南", revision: "agents-hash", state: "current" },
    soul: { content: "价值观", revision: "soul-hash", state: "current" },
    heartbeat: { content: "- 复查跟进任务。", revision: "heartbeat-hash", state: "current" },
    user: { content: "", revision: null, state: "missing" },
    peers: { content: "", revision: null, state: "missing" },
    intro: { content: "", revision: null, state: "missing" },
    workspace_path_id: "wp-linked",
  } };
}

describe("ProjectDetail", () => {
  it.each([false, true])("edits the current project's single vault grant (agent %s)", async isAgent => {
    const detail = isAgent ? agentProject() : mockDetail();
    const initial = { vault: false };
    detail.file_permissions = initial;
    vi.mocked(api.getProjectDetail).mockImplementation(async () => ({ ...detail }));
    const save = vi.mocked(api.setProjectFilePermissions).mockReset().mockImplementation(async (_, __, value) => {
      detail.file_permissions = value;
    });
    render(<ProjectDetail projectId="p1" entry={isAgent ? "agent" : undefined} navigate={navigate} />);
    const panel = () => within(screen.getByRole("region", { name: "权限配置" }));
    await screen.findByRole("region", { name: "权限配置" });
    expect(panel().getByRole("button", { name: "权限配置" }).getAttribute("aria-expanded")).toBe("true");
    const grant = () => panel().getByRole("checkbox", { name: "NoEnding 档案权限" });
    expect(panel().getAllByRole("checkbox")).toHaveLength(1);
    expect(Boolean(panel().queryByText(/任一现职授权即可访问/))).toBe(isAgent);
    expect(grant()).toHaveProperty("checked", false);
    fireEvent.click(grant());
    expect(panel().getByText(/使用 CLI 或 MCP 无需/)).toBeTruthy();
    expect(panel().getByText("未保存")).toBeTruthy();
    fireEvent.click(panel().getByText("取消"));
    expect(panel().queryByText("未保存")).toBeNull();
    expect(save).not.toHaveBeenCalled();
    fireEvent.click(grant());
    fireEvent.click(panel().getByText("保存权限"));
    const one = { vault: true };
    await waitFor(() => expect(panel().queryByText("保存权限")).toBeNull());
    expect(save).toHaveBeenCalledWith("p1", initial, one);
    expect(grant()).toHaveProperty("checked", true);
    fireEvent.click(grant());
    expect(panel().getByText(/关闭权限被收回的终端/)).toBeTruthy();
    save.mockRejectedValueOnce("授权记录写入失败");
    fireEvent.click(panel().getByText("保存权限"));
    await screen.findByText("授权记录写入失败");
    expect(save).toHaveBeenLastCalledWith("p1", one, initial);
    expect(detail.file_permissions).toEqual(one);
  });

  it("shows the agent's assigned tasks separately from the archive project's linked tasks", async () => {
    const detail = agentProject();
    const assigned = { id: "assigned", title: "按分工负责的任务", description: "", visibility: "normal" as const, created_at: "", updated_at: "" };
    detail.workstreams = [{ workstream: { ...assigned, id: "archive-linked", title: "仅关联档案项目的任务" } }];
    detail.agent_workstreams = [{ workstream: assigned }];
    vi.mocked(api.getProjectDetail).mockResolvedValue(detail);
    render(<ProjectDetail projectId="p1" entry="agent" navigate={navigate} />);

    const list = within(await screen.findByRole("region", { name: "负责的任务列表" }));
    fireEvent.click(list.getByRole("button", { name: assigned.title }));
    expect(navigate).toHaveBeenCalledWith({ view: "workstream", workstreamId: assigned.id, initialTitle: assigned.title });
    expect(screen.queryByText("仅关联档案项目的任务")).toBeNull();
    expect(screen.queryByRole("button", { name: "新建任务" })).toBeNull();

    vi.mocked(api.getProjectDetail).mockResolvedValue({ ...detail, agent_workstreams: [] });
    act(() => notifyDataChanged([]));
    expect(await screen.findByText("暂无分工范围内的任务。")).toBeTruthy();
  });

  it("checks deferred paths on project entry and all project paths on explicit refresh", async () => {
    const detail = mockDetail();
    vi.mocked(api.getProjectDetail).mockResolvedValue(detail);
    vi.mocked(api.refreshProjectPaths).mockImplementation(async (_id, manual) => {
      if (manual) {
        vi.mocked(api.getProjectDetail).mockResolvedValue({
          ...detail,
          workspace_paths: detail.workspace_paths.map(path => ({ ...path, exists: false })),
        });
      }
      return { refreshed: manual, moved_to: null, failed: 0 };
    });
    render(<ProjectDetail projectId="p1" navigate={navigate} />);
    const refresh = await screen.findByRole("button", { name: "刷新工作目录" });
    expect(api.refreshProjectPaths).toHaveBeenCalledWith("p1", false);
    await act(async () => { window.dispatchEvent(new Event("noending:sync")); });
    expect(api.refreshProjectPaths).toHaveBeenCalledTimes(1);
    fireEvent.click(refresh);
    expect(api.refreshProjectPaths).toHaveBeenLastCalledWith("p1", true);
    expect(await within(screen.getByRole("region", { name: "工作目录" })).findAllByText("目录不存在")).toHaveLength(detail.workspace_paths.length);
  });

  it("switches project subpages in the title bar with shared sessions and skills", async () => {
    const detail = agentProject();
    detail.workspace_paths[0].exists = false;
    detail.sessions[0].last_activity_at = "2026-11-01T12:00:00Z";
    detail.sessions[1].last_activity_at = null;
    detail.sessions[1].started_at = "2026-10-02T10:00:00+08:00";
    detail.sessions.push({ ...detail.sessions[1], id: "older-session", title: "较早会话", started_at: null, last_activity_at: "2026-10-02T01:00:00Z" });
    vi.mocked(api.getProjectDetail).mockResolvedValue(detail);
    const { rerender } = render(<ProjectDetail projectId="p1" navigate={navigate} />);

    await screen.findByText("Test Project");
    const newSessionBtn = screen.getByRole("button", { name: "新建会话" });
    const skills = within(screen.getByRole("complementary", { name: "详情栏" })).getByRole("region", { name: "技能" });
    expect(screen.getByText("Git 项目")).toBeTruthy();
    expect(screen.getByRole("region", { name: "项目摘要" })).toBeTruthy();
    expect(screen.getByRole("region", { name: "关联任务" })).toBeTruthy();
    expect(screen.queryByRole("region", { name: "职位" })).toBeNull();
    const workingDirectories = screen.getByRole("region", { name: "工作目录" });
    expect(within(workingDirectories).getByTitle("/z/main/worktree")).toBeTruthy();
    const tabs = within(screen.getByRole("group", { name: "项目子页" }));
    const projectTab = tabs.getByRole("button", { name: "项目详情", pressed: true });
    const agentTab = tabs.getByRole("button", { name: "智能体详情", pressed: false });
    fireEvent.click(agentTab);
    expect(navigate).toHaveBeenLastCalledWith({ view: "project", projectId: "p1", initialTitle: "Test Project", entry: "agent" });

    await act(async () => rerender(<ProjectDetail projectId="p1" navigate={navigate} entry="agent" />));
    expect(tabs.getByRole("button", { name: "智能体详情", pressed: true })).toBe(agentTab);
    expect(screen.queryByRole("region", { name: "项目摘要" })).toBeNull();
    expect(screen.getByRole("region", { name: "负责的任务" })).toBeTruthy();
    const archive = within(screen.getByRole("region", { name: "档案" }));
    expect(archive.getByRole("heading", { name: "档案" })).toBeTruthy();
    const card = within(screen.getByRole("region", { name: "公开名片" }));
    expect(card.getByTitle("智能体 ID · " + detail.agent.id)).toBeTruthy();
    expect(card.getByRole("button", { name: "复制智能体 ID" })).toBeTruthy();
    expect(card.getByText("Test Project")).toBeTruthy();
    expect(archive.getByText("创建时间").closest("dt")?.nextElementSibling?.querySelector("time")?.dateTime)
      .toBe("2026-10-01T00:00:00Z");
    expect(archive.getByText("最近活跃时间").closest("dt")?.nextElementSibling?.querySelector("time")?.dateTime)
      .toBe("2026-10-02T10:00:00+08:00");
    expect(archive.queryByText("运行指南")).toBeNull();
    expect(archive.getByText("/a/linked/worktree")).toBeTruthy();
    expect(archive.getByText("目录不存在")).toBeTruthy();
    expect(archive.getByRole("button", { name: "复制档案目录" })).toBeTruthy();
    expect(archive.queryByRole("button", { name: "打开档案目录" })).toBeNull();
    expect(screen.queryByTitle("/z/main/worktree")).toBeNull();
    expect(screen.getByRole("region", { name: "技能" })).toBe(skills);
    const sessions = screen.getByRole("region", { name: "会话" });
    expect(within(sessions).getByRole("button", { name: "档案会话" })).toBeTruthy();
    expect(screen.queryByRole("button", { name: "Session 1" })).toBeNull();
    expect(screen.getByRole("region", { name: "SOUL.md" })).toBeTruthy();
    expect(screen.queryByRole("region", { name: "职位" })).toBeNull();
    expect(screen.getByRole("region", { name: "AGENTS.md" })).toBeTruthy();
    expect(screen.queryByRole("region", { name: "所属项目" })).toBeNull();
    const restored = agentProject();
    restored.sessions = restored.sessions.filter(session => session.workspace_path_id !== restored.agent.workspace_path_id);
    vi.mocked(api.getProjectDetail).mockResolvedValue(restored);
    await act(async () => { window.dispatchEvent(new Event("noending:sync")); });
    expect(archive.getByText("暂无活跃记录")).toBeTruthy();
    fireEvent.click(archive.getByRole("button", { name: "打开档案目录" }));
    expect(api.openPath).toHaveBeenCalledWith("/a/linked/worktree");
    fireEvent.click(within(sessions).getByRole("button", { name: "新建会话" }));
    expect(navigate).toHaveBeenLastCalledWith({ view: "new-session", projectId: "p1", preferArchive: true });
    fireEvent.click(projectTab);
    expect(navigate).toHaveBeenLastCalledWith({ view: "project", projectId: "p1", initialTitle: "Test Project" });
    await act(async () => rerender(<ProjectDetail projectId="p1" navigate={navigate} />));
    expect(screen.getByRole("button", { name: "新建会话" })).toBe(newSessionBtn);
    fireEvent.click(newSessionBtn);
    expect(navigate).toHaveBeenLastCalledWith({ view: "new-session", projectId: "p1" });
  });

  it("publishes only chosen profile sessions and addresses their mailbox from the public card", async () => {
    const detail = agentProject();
    const specialty = "跨平台回归、用户体验测试";
    detail.agent.intro = { content: "可以找我做验收", revision: "first", state: "current" };
    detail.sessions.push({ ...detail.sessions[1], id: "archived", title: "已归档会话", archived_at: "2026-10-01T00:00:00Z" });
    vi.mocked(api.getProjectDetail).mockResolvedValue(detail);
    const contact = { session_id: "archive-session", label: "交付验收", responsibility: "安排复测", is_default: true };
    vi.mocked(api.updateAgentProfile).mockImplementationOnce(async () => {
      const agent = { ...detail.agent, intro: { ...detail.agent.intro, revision: "second" },
        specialty, positions: ["任务负责人 · 合并验收"], contacts: [contact], identity: "# Test Project\n\n## 联系会话" };
      vi.mocked(api.getProjectDetail).mockResolvedValue({ ...detail, agent });
      return agent;
    });
    render(<ProjectDetail projectId="p1" navigate={navigate} entry="agent" />);
    const card = within(await screen.findByRole("region", { name: "公开名片" }));
    fireEvent.click(card.getByRole("button", { name: "编辑名片" }));
    const edit = within(screen.getByRole("dialog", { name: "编辑名片" }));
    fireEvent.click(edit.getByRole("button", { name: /添加联系会话/ }));
    expect(screen.queryByRole("option", { name: /已归档会话|Session 1/ })).toBeNull();
    fireEvent.click(screen.getByRole("option", { name: /档案会话/ }));
    const submit = edit.getByRole("button", { name: "保存修改" });
    expect(submit).toHaveProperty("disabled", true);
    fireEvent.change(edit.getByLabelText("公开名称 1"), { target: { value: contact.label } });
    fireEvent.change(edit.getByLabelText("会话分工 1"), { target: { value: contact.responsibility } });
    const expertise = edit.getByRole("textbox", { name: "职业专长" });
    fireEvent.change(expertise, { target: { value: "字".repeat(81) } });
    expect(submit).toHaveProperty("disabled", true);
    fireEvent.change(expertise, { target: { value: specialty } });
    fireEvent.click(submit);
    await card.findByText("安排复测");
    expect(api.updateAgentProfile).toHaveBeenCalledWith("p1", "first", { file: "card", content: detail.agent.intro.content, specialty, contacts: [contact] });
    expect(card.getByText(specialty)).toBeTruthy();
    expect(card.getByText("任务负责人 · 合并验收")).toBeTruthy();
    expect(card.getByTitle("交付验收会话 ID · archive-session")).toBeTruthy();
    fireEvent.click(card.getByRole("button", { name: "查看 IDENTITY.md" }));
    expect(card.getByText(/## 联系会话/)).toBeTruthy();
    fireEvent.click(card.getByRole("button", { name: "查看名片" }));
    fireEvent.click(card.getByRole("button", { name: "给交付验收写信" }));
    const compose = within(screen.getByRole("dialog", { name: "写信" }));
    fireEvent.change(compose.getByLabelText("信件正文"), { target: { value: "请复测" } });
    fireEvent.click(compose.getByRole("button", { name: "发信" }));
    await waitFor(() => expect(api.mailboxSend).toHaveBeenCalledWith(contact.session_id, "请复测"));
  });

  it("edits and restores the introduction in the agent detail sidebar", async () => {
    const detail = agentProject();
    const intro = { content: "### 什么时候找我\n\n- 我可以帮你核对发布验收。", revision: "intro-hash", state: "current" } as const;
    const templateIntro = "### 发布验收\n\n- 我会复查交付与证据。";
    vi.mocked(api.getProjectDetail).mockResolvedValue(detail);
    vi.mocked(api.listAgentTemplates).mockResolvedValue({
      templates: [
        { id: "review", revision: "v1", name: "验收模板", documents: { agents: null, soul: "仔细核对", heartbeat: null, user: null, intro: templateIntro } },
        { id: "personality", revision: "v1", name: "只有性格", documents: { agents: null, soul: "独立工作", heartbeat: null, user: null, intro: null } },
      ],
      unreadable_templates: [],
    });
    vi.mocked(api.updateAgentProfile).mockImplementation(async (_id, _revision, patch) => {
      const saved = { ...detail.agent, intro: { ...intro, content: patch.content } };
      vi.mocked(api.getProjectDetail).mockResolvedValue({ ...detail, agent: saved });
      return saved;
    });
    const { rerender } = render(<ProjectDetail projectId="p1" navigate={navigate} />);
    await screen.findByRole("button", { name: "智能体详情" });
    expect(screen.queryByRole("region", { name: "公开名片" })).toBeNull();
    await act(async () => rerender(<ProjectDetail projectId="p1" navigate={navigate} entry="agent" />));

    const sidebar = screen.getByRole("complementary", { name: "详情栏" });
    const section = within(sidebar).getByRole("region", { name: "公开名片" });
    expect(within(section).getByText("尚未填写简介")).toBeTruthy();

    fireEvent.click(within(section).getByRole("button", { name: "编辑名片" }));
    const edit = within(screen.getByRole("dialog", { name: "编辑名片" }));
    const editor = edit.getByRole("textbox", { name: "名片简介" });
    fireEvent.change(editor, { target: { value: "字".repeat(201) } });
    expect(edit.getByRole("button", { name: "保存修改" })).toHaveProperty("disabled", true);
    fireEvent.change(editor, { target: { value: intro.content } });
    fireEvent.click(edit.getByRole("button", { name: "保存修改" }));
    expect(await within(section).findByRole("heading", { name: "什么时候找我" })).toBeTruthy();
    expect(within(section).getByRole("listitem").textContent).toBe("我可以帮你核对发布验收。");
    expect(api.updateAgentProfile).toHaveBeenCalledWith("p1", null, { file: "card", content: intro.content, contacts: [] });

    fireEvent.click(within(section).getByRole("button", { name: "从模板恢复简介" }));
    const restore = within(screen.getByRole("dialog", { name: "从模板恢复简介" }));
    fireEvent.click(await restore.findByRole("button", { name: "智能体模板：选择模板" }));
    expect(screen.queryByRole("option", { name: "只有性格" })).toBeNull();
    fireEvent.click(screen.getByRole("option", { name: "验收模板" }));
    expect(restore.getByRole("heading", { name: "发布验收" })).toBeTruthy();
    expect(within(section).getByRole("heading", { name: "什么时候找我" })).toBeTruthy();
    fireEvent.click(restore.getByRole("button", { name: "确认恢复" }));
    expect(await within(section).findByRole("heading", { name: "发布验收" })).toBeTruthy();
    expect(api.updateAgentProfile).toHaveBeenLastCalledWith("p1", intro.revision, { file: "intro", content: templateIntro });
  });

  it("creates an absent USER.md from the archive editor and renders the saved Markdown", async () => {
    const detail = agentProject();
    const user = { content: "### 沟通偏好\n\n- 用户多次先问交付结论，再追问风险。", revision: "user-hash", state: "current" } as const;
    vi.mocked(api.getProjectDetail).mockResolvedValue(detail);
    vi.mocked(api.updateAgentProfile).mockImplementation(async () => {
      const saved = { ...detail.agent, user };
      vi.mocked(api.getProjectDetail).mockResolvedValue({ ...detail, agent: saved });
      return saved;
    });
    render(<ProjectDetail projectId="p1" navigate={navigate} entry="agent" />);

    const section = within(await screen.findByRole("region", { name: "USER.md" }));
    const edit = section.getByRole("button", { name: "编辑 USER.md" });
    expect(section.getByRole("button", { name: "USER.md", expanded: false })).toBeTruthy();
    expect(section.queryByRole("button", { name: "刷新用户印象" })).toBeNull();
    fireEvent.click(edit);
    const editor = section.getByRole("textbox", { name: "USER.md" });
    expect(editor).toHaveProperty("value", "");
    fireEvent.change(editor, { target: { value: user.content } });
    fireEvent.click(section.getByRole("button", { name: "保存修改" }));
    expect(api.updateAgentProfile).toHaveBeenCalledWith("p1", null, { file: "user", content: user.content });
    expect(await section.findByRole("heading", { name: "沟通偏好" })).toBeTruthy();
    expect(section.getByRole("listitem").textContent).toBe("用户多次先问交付结论，再追问风险。");
    expect(document.activeElement).toBe(edit);
    fireEvent.click(edit);
    expect(section.getByRole("textbox", { name: "USER.md" })).toHaveProperty("value", user.content);
  });

  it("keeps PEERS.md edits and template restores separate from USER.md and the public card", async () => {
    const detail = agentProject();
    detail.agent.user = { content: "用户偏好短答", revision: "user-hash", state: "current" };
    const peersText = "Ned · 1234：关注并发一致性";
    const templateText = "按名称与 ID 记录印象";
    const documents = { agents: null, soul: null, heartbeat: null, user: "模板中的用户印象", intro: null };
    vi.mocked(api.listAgentTemplates).mockResolvedValue({
      templates: [
        { id: "legacy", revision: "v1", name: "仅用户印象", documents },
        { id: "review", revision: "v1", name: "协作模板", documents: { ...documents, peers: templateText } },
      ],
      unreadable_templates: [],
    });
    vi.mocked(api.getProjectDetail).mockResolvedValue(detail);
    vi.mocked(api.updateAgentProfile).mockImplementation(async (_id, revision, patch) => {
      const peers = { content: patch.content, revision: revision ? "restored" : "peers-hash", state: "current" } as const;
      const saved = { ...detail.agent, peers };
      vi.mocked(api.getProjectDetail).mockResolvedValue({ ...detail, agent: saved });
      return saved;
    });
    render(<ProjectDetail projectId="p1" navigate={navigate} entry="agent" />);

    const section = within(await screen.findByRole("region", { name: "PEERS.md" }));
    fireEvent.click(section.getByRole("button", { name: "PEERS.md" }));
    expect(section.getByText("合作后可按名称和智能体 ID 记录对其他智能体的印象。")).toBeTruthy();
    fireEvent.click(section.getByRole("button", { name: "编辑 PEERS.md" }));
    const editor = section.getByRole("textbox", { name: "PEERS.md" });
    expect(editor).toHaveProperty("value", "");
    fireEvent.change(editor, { target: { value: peersText } });
    fireEvent.click(section.getByRole("button", { name: "保存修改" }));
    await section.findByText(peersText);
    expect(api.updateAgentProfile).toHaveBeenCalledWith("p1", null, { file: "peers", content: peersText });
    const publicCard = screen.getByRole("region", { name: "公开名片" });
    expect(publicCard.textContent).not.toContain(peersText);
    expect(publicCard.textContent).not.toContain(detail.agent.user.content);
    fireEvent.click(section.getByRole("button", { name: "从模板恢复 PEERS.md" }));
    const restore = within(screen.getByRole("dialog", { name: "从模板恢复 PEERS.md" }));
    fireEvent.click(await restore.findByRole("button", { name: "智能体模板：选择模板" }));
    expect(screen.queryByRole("option", { name: "仅用户印象" })).toBeNull();
    fireEvent.click(screen.getByRole("option", { name: "协作模板" }));
    expect(restore.getByText(templateText)).toBeTruthy();
    fireEvent.click(restore.getByRole("button", { name: "确认恢复" }));
    await section.findByText(templateText);
    expect(api.updateAgentProfile).toHaveBeenLastCalledWith("p1", "peers-hash", { file: "peers", content: templateText });
    const user = within(screen.getByRole("region", { name: "USER.md" }));
    fireEvent.click(user.getByRole("button", { name: "USER.md" }));
    expect(user.getByText(detail.agent.user.content)).toBeTruthy();
  });

  it("shows individual file-named archive cards only on the agent subpage", async () => {
    vi.mocked(api.getProjectDetail).mockResolvedValue(agentProject());
    const { rerender } = render(<ProjectDetail projectId="p1" navigate={navigate} />);
    await screen.findByRole("button", { name: "智能体详情" });
    const filenames = ["SOUL.md", "HEARTBEAT.md", "USER.md", "PEERS.md", "AGENTS.md"];
    for (const filename of filenames) {
      expect(screen.queryByRole("region", { name: filename })).toBeNull();
    }

    await act(async () => rerender(<ProjectDetail projectId="p1" navigate={navigate} entry="agent" />));
    const archiveCards = screen.getAllByRole("region").map(region => region.getAttribute("aria-label") ?? "")
      .filter(label => filenames.includes(label));
    expect(archiveCards).toEqual(filenames);
    for (const filename of filenames) {
      const card = within(screen.getByRole("region", { name: filename }));
      expect(card.getByRole("button", { name: filename, expanded: false })).toBeTruthy();
      expect(card.getByRole("button", { name: `编辑 ${filename}` })).toBeTruthy();
    }
    expect(screen.queryByRole("region", { name: "档案文档" })).toBeNull();
    expect(screen.queryByRole("region", { name: "运行指南" })).toBeNull();
    expect(screen.queryByRole("button", { name: "重置运行指南" })).toBeNull();

    const soul = within(screen.getByRole("region", { name: "SOUL.md" }));
    const heartbeat = within(screen.getByRole("region", { name: "HEARTBEAT.md" }));
    fireEvent.click(heartbeat.getByRole("button", { name: "HEARTBEAT.md" }));
    fireEvent.click(soul.getByRole("button", { name: "编辑 SOUL.md" }));
    fireEvent.change(soul.getByRole("textbox", { name: "SOUL.md" }), { target: { value: "一份草稿" } });
    fireEvent.click(soul.getByRole("button", { name: "SOUL.md" }));
    expect(soul.queryByRole("textbox")).toBeNull();
    expect(heartbeat.getByText("复查跟进任务。")).toBeTruthy();
    fireEvent.click(soul.getByRole("button", { name: "SOUL.md" }));
    expect(soul.getByRole("textbox", { name: "SOUL.md" })).toHaveProperty("value", "一份草稿");
  });

  it("saves a user edit to AGENTS.md and restores it from an archive template after preview", async () => {
    const detail = agentProject();
    const guide = "### 按验收清单工作";
    vi.mocked(api.getProjectDetail).mockResolvedValue(detail);
    vi.mocked(api.listAgentTemplates).mockResolvedValue({
      templates: [{ id: "review", revision: "v1", name: "验收模板", documents: { agents: guide, soul: null, heartbeat: null, user: null, intro: null } }],
      unreadable_templates: [],
    });
    vi.mocked(api.updateAgentProfile).mockImplementation(async (_id, revision, patch) => {
      const saved = { ...detail.agent, agents: { ...detail.agent.agents, revision: `${revision}-next`, content: patch.content } };
      vi.mocked(api.getProjectDetail).mockResolvedValue({ ...detail, agent: saved });
      return saved;
    });
    render(<ProjectDetail projectId="p1" navigate={navigate} entry="agent" />);

    const card = within(await screen.findByRole("region", { name: "AGENTS.md" }));
    fireEvent.click(card.getByRole("button", { name: "编辑 AGENTS.md" }));
    fireEvent.change(card.getByRole("textbox", { name: "AGENTS.md" }), { target: { value: "本地运行指南" } });
    fireEvent.click(card.getByRole("button", { name: "保存修改" }));
    await card.findByText("本地运行指南");
    expect(api.updateAgentProfile).toHaveBeenCalledWith("p1", "agents-hash", { file: "agents", content: "本地运行指南" });

    fireEvent.click(card.getByRole("button", { name: "从模板恢复 AGENTS.md" }));
    const restore = within(screen.getByRole("dialog", { name: "从模板恢复 AGENTS.md" }));
    fireEvent.click(await restore.findByRole("button", { name: "智能体模板：选择模板" }));
    fireEvent.click(screen.getByRole("option", { name: "验收模板" }));
    expect(restore.getByRole("heading", { name: "按验收清单工作" })).toBeTruthy();
    expect(card.getByText("本地运行指南")).toBeTruthy();
    fireEvent.click(restore.getByRole("button", { name: "确认恢复" }));
    await card.findByRole("heading", { name: "按验收清单工作" });
    expect(api.updateAgentProfile).toHaveBeenLastCalledWith("p1", "agents-hash-next", { file: "agents", content: guide });
  });

  it("shows and edits heartbeat instructions in the agent archive", async () => {
    const detail = agentProject();
    const content = "- 查收发布验收回执。";
    const heartbeat = { ...detail.agent.heartbeat, content, revision: "edited-heartbeat" };
    vi.mocked(api.getProjectDetail).mockResolvedValue(detail);
    vi.mocked(api.updateAgentProfile).mockImplementation(async () => {
      const saved = { ...detail.agent, heartbeat };
      vi.mocked(api.getProjectDetail).mockResolvedValue({ ...detail, agent: saved });
      return saved;
    });
    const { rerender } = render(<ProjectDetail projectId="p1" navigate={navigate} />);
    await screen.findByRole("button", { name: "智能体详情" });
    expect(screen.queryByRole("region", { name: "HEARTBEAT.md" })).toBeNull();
    await act(async () => rerender(<ProjectDetail projectId="p1" navigate={navigate} entry="agent" />));

    const section = screen.getByRole("region", { name: "HEARTBEAT.md" });
    fireEvent.click(within(section).getByRole("button", { name: "HEARTBEAT.md", expanded: false }));
    expect(within(section).getByRole("listitem").textContent).toBe("复查跟进任务。");
    const edit = within(section).getByRole("button", { name: "编辑 HEARTBEAT.md" });
    fireEvent.click(edit);
    const editor = within(section).getByRole("textbox", { name: "HEARTBEAT.md" });
    expect(editor).toHaveProperty("value", detail.agent.heartbeat.content);
    fireEvent.change(editor, { target: { value: content } });
    fireEvent.click(within(section).getByRole("button", { name: "保存修改" }));
    expect(api.updateAgentProfile).toHaveBeenCalledWith("p1", "heartbeat-hash", { file: "heartbeat", content });
    expect(await within(section).findByText("查收发布验收回执。")).toBeTruthy();
    expect(document.activeElement).toBe(edit);
  });

  it("manages heartbeats in the sidebar and only offers eligible archive sessions", async () => {
    const detail = agentProject();
    const archiveSession = detail.sessions[1];
    vi.mocked(api.getProjectDetail).mockResolvedValue({ ...detail, sessions: [
      ...detail.sessions,
      { ...archiveSession, id: "archived", title: "已归档会话", archived_at: "2026-10-01T02:00:00Z" },
      { ...archiveSession, id: "not-resumable", title: "不可续接的档案会话" },
    ] });
    vi.mocked(api.getSessionTerminalStates).mockImplementation(async ids => Object.fromEntries(
      ids.map(id => [id, { available: id !== "not-resumable", reason: null }]),
    ));
    const heartbeat: AgentHeartbeat = {
      id: "heartbeat", session_id: archiveSession.id, template_id: null,
      definition: { kind: "heartbeat", frequency: { kind: "interval", minutes: 45 } },
      next_at: 2_000_000_000, last_at: null, last_result: null, finished: false,
    };
    vi.mocked(api.saveSessionSchedule).mockImplementation(async () => {
      vi.mocked(api.listAgentHeartbeats).mockResolvedValue([heartbeat]);
    });
    vi.mocked(api.setSessionScheduleEnabled).mockImplementation(async (_session, _id, enabled) => {
      vi.mocked(api.listAgentHeartbeats).mockResolvedValue([{ ...heartbeat, next_at: enabled ? heartbeat.next_at : null }]);
    });
    render(<ProjectDetail projectId="p1" navigate={navigate} entry="agent" />);

    const sidebar = await screen.findByRole("complementary", { name: "详情栏" });
    const section = within(sidebar).getByRole("region", { name: "心跳设置" });
    const guidance = screen.getByRole("region", { name: "HEARTBEAT.md" });
    expect(within(guidance).getByRole("button", { name: "编辑 HEARTBEAT.md" })).toBeTruthy();
    expect(within(guidance).queryByRole("button", { name: "新建心跳" })).toBeNull();
    expect(within(sidebar).queryByRole("region", { name: "HEARTBEAT.md" })).toBeNull();
    const add = within(section).getByRole("button", { name: "新建心跳" });
    await waitFor(() => expect(add).toHaveProperty("disabled", false));
    fireEvent.click(add);
    const form = within(screen.getByRole("dialog", { name: "新建心跳" }));
    const save = form.getByRole("button", { name: "保存" });
    expect(save).toHaveProperty("disabled", true);
    expect(form.queryByLabelText("提示词")).toBeNull();
    fireEvent.click(form.getByRole("button", { name: /^接收会话/ }));
    const choices = within(screen.getByRole("listbox", { name: "接收会话" }));
    expect(choices.getAllByRole("option").map(option => option.textContent)).toEqual(["档案会话"]);
    fireEvent.click(choices.getByRole("option", { name: "档案会话" }));
    fireEvent.change(form.getByLabelText("间隔（分钟）"), { target: { value: "45" } });
    fireEvent.click(save);
    expect(api.saveSessionSchedule).toHaveBeenCalledWith(archiveSession.id, null, heartbeat.definition, null);
    const pause = await within(section).findByRole("button", { name: "暂停档案会话的心跳" });
    expect(within(section).queryByRole("button", { name: /删除.*心跳/ })).toBeNull();
    fireEvent.click(within(section).getByRole("button", { name: "编辑档案会话的心跳" }));
    const edit = within(screen.getByRole("dialog", { name: "编辑心跳" }));
    expect(edit.getByLabelText("间隔（分钟）")).toHaveProperty("value", "45");
    fireEvent.click(edit.getByRole("button", { name: "取消" }));
    fireEvent.click(pause);
    expect(api.setSessionScheduleEnabled).toHaveBeenCalledWith(archiveSession.id, heartbeat.id, false);
    fireEvent.click(await within(section).findByRole("button", { name: "启用档案会话的心跳" }));
    expect(api.setSessionScheduleEnabled).toHaveBeenCalledWith(archiveSession.id, heartbeat.id, true);
    expect(await within(section).findByRole("button", { name: "暂停档案会话的心跳" })).toBeTruthy();
  });

  it("repairs a missing archive through its properties card", async () => {
    const detail = agentProject();
    detail.agent.intro = { state: "current", content: "", revision: "fresh-card" };
    vi.mocked(api.getProjectDetail).mockResolvedValue({
      ...detail,
      workspace_paths: detail.workspace_paths.map(path =>
        path.id === detail.agent.workspace_path_id ? { ...path, exists: false } : path),
      agent: { ...detail.agent, soul: { content: "", revision: null, state: "missing" } },
    });
    vi.mocked(api.prepareAgentFiles).mockImplementation(async () => {
      vi.mocked(api.getProjectDetail).mockResolvedValue(detail);
      return detail.agent;
    });
    render(<ProjectDetail projectId="p1" navigate={navigate} entry="agent" />);

    const archive = within(await screen.findByRole("region", { name: "档案" }));
    const repair = archive.getByRole("button", { name: "修复档案" });
    expect(archive.queryByRole("button", { name: "打开档案目录" })).toBeNull();
    fireEvent.click(repair);
    expect(api.prepareAgentFiles).toHaveBeenCalledWith("p1");
    expect(await archive.findByRole("button", { name: "打开档案目录" })).toBeTruthy();
    expect(archive.queryByRole("button", { name: "修复档案" })).toBeNull();
    expect(screen.getByRole("button", { name: "编辑 SOUL.md" })).toBeTruthy();
  });

  it("uses project deletion and returns to the originating archive filter", async () => {
    const detail = agentProject();
    const archived = { ...detail, sessions: [], project: { ...detail.project, visibility: "archived" as const } };
    vi.mocked(api.getProjectDetail).mockResolvedValue(detail);
    vi.mocked(api.archiveProject).mockImplementation(async () => {
      vi.mocked(api.getProjectDetail).mockResolvedValue(archived);
      return archived.project;
    });
    vi.mocked(api.deleteProjectPermanently).mockResolvedValue({ warnings: [] });
    render(<ProjectDetail projectId="p1" navigate={navigate} fromAgents />);
    fireEvent.click(await screen.findByRole("button", { name: "归档项目" }));
    fireEvent.click(await screen.findByRole("button", { name: "永久删除项目" }));
    expect(screen.getByText(/档案目录及其中的文件也会永久删除/)).toBeTruthy();
    expect(api.deleteProjectPermanently).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole("button", { name: "永久删除" }));
    await waitFor(() => expect(navigate).toHaveBeenCalledWith({ view: "projects", scope: "archived", agentOnly: true }));
    expect(api.deleteProjectPermanently).toHaveBeenCalledWith("p1", { view: "projects", scope: "archived", agentOnly: true });
  });

  it("does not offer new sessions in chat-directory projects", async () => {
    const agentDetail = mockDetail();
    agentDetail.kind = "directory_group";
    agentDetail.project.name = "Codex Chat";
    vi.mocked(api.getProjectDetail).mockResolvedValue(agentDetail);
    render(<ProjectDetail projectId="p1" navigate={navigate} />);

    await screen.findByText("Codex Chat");
    expect(screen.queryByRole("group", { name: "项目子页" })).toBeNull();
    expect(screen.queryByRole("button", { name: "新建会话" })).toBeNull();
  });

  it("treats former storage projects like ordinary projects", async () => {
    const detail = mockDetail();
    detail.kind = "single_directory";
    detail.project = { ...detail.project, id: "noending-system", name: ".noending", git_id: null };
    vi.mocked(api.getProjectDetail).mockResolvedValue(detail);
    render(<ProjectDetail projectId={detail.project.id} navigate={navigate} />);
    await screen.findByRole("heading", { name: ".noending" });
    const sessions = within(screen.getByRole("region", { name: "会话" }));
    expect(sessions.getByRole("button", { name: /^Session 1/ })).toBeTruthy();
    fireEvent.click(sessions.getByRole("button", { name: "新建会话" }));
    expect(navigate).toHaveBeenCalledWith({ view: "new-session", projectId: "noending-system" });
    expect(screen.getByRole("button", { name: "重命名" })).toBeTruthy();
    expect(screen.getByRole("button", { name: "归档项目" })).toBeTruthy();
  });

  it("uses the same project route when directories are missing", async () => {
    const d = mockDetail();
    d.workspace_paths = d.workspace_paths.map(path => ({ ...path, exists: false }));
    vi.mocked(api.getProjectDetail).mockResolvedValue(d);
    render(<ProjectDetail projectId="p1" navigate={navigate} />);
    const newSession = await screen.findByRole("button", { name: "新建会话" });
    fireEvent.click(newSession);
    expect(navigate).toHaveBeenCalledWith({ view: "new-session", projectId: "p1" });
  });

  it("creates a task in this project and refreshes its associated task list", async () => {
    const d = mockDetail();
    // A missing directory does not block creation while another still exists.
    d.workspace_paths[0].exists = false;
    vi.mocked(api.listProjectCards).mockResolvedValue([{
      id: "p1", name: "Test Project", kind: "single_directory", visibility: "normal",
      path_count: 2, missing_path_count: 1, search_paths: ["/z/main/worktree"], representative_paths: ["/z/main/worktree"],
      name_customized: false, workstream_count: 0, session_count: 0,
      last_activity_at: null, updated_at: "",
    }]);
    vi.mocked(api.getProjectDetail).mockImplementation(async () => ({ ...d }));
    vi.mocked(api.createWorkstream).mockImplementation(async () => {
      const task = { id: "task-created", title: "从项目新建的任务", description: "",
        visibility: "normal" as const, created_at: "", updated_at: "" };
      d.workstreams = [{ workstream: task }];
      return task;
    });
    render(<ProjectDetail projectId="p1" navigate={navigate} />);
    fireEvent.click(await screen.findByRole("button", { name: "新建任务" }));
    expect(screen.getByRole("dialog", { name: "新建任务" })).toBeTruthy();
    await screen.findByRole("button", { name: "移除项目 Test Project" });
    fireEvent.change(screen.getByRole("textbox", { name: "标题" }), { target: { value: "从项目新建的任务" } });
    fireEvent.submit(screen.getByRole("textbox", { name: "标题" }).closest("form")!);
    await waitFor(() => expect(api.createWorkstream).toHaveBeenCalledWith("从项目新建的任务", "", ["p1"]));
    const taskLink = await screen.findByRole("button", { name: "从项目新建的任务" });
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(screen.getByRole("heading", { name: "关联任务（1）" })).toBeTruthy();
    fireEvent.click(taskLink);
    expect(navigate).toHaveBeenCalledWith({ view: "workstream", workstreamId: "task-created", initialTitle: "从项目新建的任务" });
  });

  it("orders git main worktree first in workspace paths list", async () => {
    vi.mocked(api.getProjectDetail).mockResolvedValue(mockDetail());
    render(<ProjectDetail projectId="p1" navigate={navigate} />);

    await screen.findByText("Test Project");
    // Even though /a/linked/worktree is alphabetically earlier, /z/main/worktree is git_kind: "main" and comes first
    expect(screen.getAllByTitle(/\/worktree$/).map(link => link.getAttribute("title")))
      .toEqual(["/z/main/worktree", "/a/linked/worktree"]);
  });

  it("shows every session newest first using actual time across offsets, with unknown times last", async () => {
    const d = mockDetail();
    const base = d.sessions[0];
    d.sessions = [
      { ...base, id: "unknown", title: "未知时间会话", started_at: null, last_activity_at: null },
      ...Array.from({ length: 12 }, (_, i) => ({ ...base, id: `dated-${i}`, title: `会话${i + 1}`, last_activity_at: `2026-10-${String(i + 1).padStart(2, "0")}T00:00:00Z` })),
      { ...base, id: "earlier", title: "跨时区较早会话", last_activity_at: "2026-10-29T01:30:00Z" },
      { ...base, id: "later", title: "跨时区较新会话", last_activity_at: "2026-10-29T10:00:00+08:00" },
    ];
    vi.mocked(api.getProjectDetail).mockResolvedValue(d);
    render(<ProjectDetail projectId="p1" navigate={navigate} />);
    const list = await screen.findByRole("region", { name: "会话列表" });
    expect(within(list).getAllByText(/^(会话\d+|跨时区.*会话|未知时间会话)$/).map(node => node.textContent)).toEqual([
      "跨时区较新会话", "跨时区较早会话", "会话12", "会话11", "会话10", "会话9", "会话8", "会话7", "会话6", "会话5", "会话4", "会话3", "会话2", "会话1", "未知时间会话",
    ]);
    fireEvent.click(within(list).getByRole("button", { name: /^未知时间会话/ }));
    expect(navigate).toHaveBeenCalledWith(expect.objectContaining({ view: "session", sessionId: "unknown" }));
  });

  it("renders desktop continue for desktop-only session rows and stops row navigation", async () => {
    const d = mockDetail();
    d.sessions[0].agent = "workbuddy";
    vi.mocked(api.getProjectDetail).mockResolvedValue(d);
    render(<ProjectDetail projectId="p1" navigate={navigate} />);

    await screen.findByText("Session 1");
    const continueBtn = screen.getByRole("button", { name: /在桌面应用中继续Session 1/ });
    expect(continueBtn).toBeTruthy();

    fireEvent.click(continueBtn);
    expect(api.continueSessionDesktop).toHaveBeenCalledWith("s1");
    // Row click should NOT have navigated to session detail
    expect(navigate).not.toHaveBeenCalled();
  });

  it("reads structured summary topics without extracting, explicitly updates with partial feedback, and regenerates separately", async () => {
    vi.mocked(api.getProjectDetail).mockResolvedValue(mockDetail());
    vi.mocked(api.getProjectContextState).mockResolvedValue({project_id: "p1", summary: { items: [{ id: "ProjectDetail.test-item-1", title: "项目状态", description: "**当前结论**", details: [] }] }, context_revision: 1, updated_at: null, pending: true, pending_sessions: 1, pending_session_summaries: 1, freshness: { refreshed_at: null, pending_messages: 0, history_rewritten_sessions: 0, unknown_coverage_sessions: 0, summary_changed_sessions: 0, scope_changed: false, pending: false },});
    render(<ProjectDetail projectId="p1" navigate={navigate} />);
    const conclusion = await screen.findByText("当前结论");
    screen.getByRole("heading", { name: "项目摘要（1）" });
    expect(conclusion.tagName).toBe("STRONG");
    expect(screen.getByRole("button", { name: "复制摘要" })).toBeTruthy();
    expect(api.updateProjectContext).not.toHaveBeenCalled();
    expect(api.regenerateProjectContext).not.toHaveBeenCalled();
    vi.mocked(api.updateProjectContext).mockResolvedValue({project_id: "p1", status: "partial", context_revision: 1, updated_sessions: [], skipped_session_ids: [], failed_sessions: [{session_id: "s1", error: "读取失败"}], remaining_pending: 1, remaining_session_summaries: 1,});
    fireEvent.click(screen.getByRole("button", {name: "更新摘要"}));
    await screen.findByText(/使用 Codex/);
    fireEvent.click(screen.getByRole("button", { name: "开始后台提取" }));
    await screen.findByText(/1 个会话待提取/);
    await screen.findByText(/Session 1：读取失败/);
    expect(screen.getByText("当前结论")).toBeTruthy();
    expect(api.updateProjectContext).toHaveBeenCalledWith("p1");
    expect(screen.getAllByRole("alert").some(el => el.textContent?.includes("Session 1：读取失败"))).toBe(true);
    vi.mocked(api.getProjectContextState).mockResolvedValue({project_id: "p1", summary: { items: [{ id: "ProjectDetail.test-item-3", title: "重新生成的结论", description: "", details: [] }] }, context_revision: 3, updated_at: null, pending: false, pending_sessions: 0, pending_session_summaries: 0, freshness: { refreshed_at: null, pending_messages: 0, history_rewritten_sessions: 0, unknown_coverage_sessions: 0, summary_changed_sessions: 0, scope_changed: false, pending: false },});
    vi.mocked(api.regenerateProjectContext).mockResolvedValue({project_id: "p1", status: "updated", context_revision: 3, updated_sessions: ["s1"], skipped_session_ids: [], failed_sessions: [], remaining_pending: 0, remaining_session_summaries: 0,});
    fireEvent.click(screen.getByRole("button", {name: "重新生成"}));
    await screen.findByText(/使用 Codex/);
    fireEvent.click(screen.getByRole("button", { name: "开始后台提取" }));
    await screen.findByText("重新生成的结论");
    expect(api.regenerateProjectContext).toHaveBeenCalledWith("p1");
    expect(screen.queryByRole("alert")).toBeNull();
    expect(screen.queryByRole("button", {name: "更新摘要"})).toBeNull();
  });

  it("can delegate regeneration to another project's session even with background extraction disabled", async () => {
    const detail = mockDetail();
    vi.mocked(api.getProjectDetail).mockResolvedValue(detail);
    vi.mocked(api.getExtractionSettings).mockResolvedValue({ tool: "none", runtime: { model: null, effort: null, provider: null } });
    vi.mocked(api.listProjectCards).mockResolvedValue(["p1", "p2"].map(id => ({
      ...detail.project, id, name: id === "p1" ? "原项目" : "整理项目", kind: "single_directory",
      path_count: 1, missing_path_count: 0, search_paths: [], representative_paths: [],
      workstream_count: 0, session_count: 1, last_activity_at: null,
    })));
    vi.mocked(api.listSessions).mockImplementation(async projectId => [{
      ...detail.sessions[0], id: projectId + "-recipient", project_id: projectId!, title: projectId + " 对话",
    }]);
    vi.mocked(api.sendSummaryDelegation).mockRejectedValueOnce("投递失败").mockImplementationOnce(async () => {
      vi.mocked(api.latestSummaryDelegation).mockResolvedValue({
        message_id: "letter", recipient: "p2-recipient", title: "p2 对话", state: "read", error: null,
      });
    });
    render(<ProjectDetail projectId="p1" navigate={navigate} />);
    const trigger = await screen.findByRole("button", { name: "重新生成" });
    await waitFor(() => expect(trigger).toHaveProperty("disabled", false));
    fireEvent.click(trigger);
    await screen.findByText(/后台提取已停用/);
    expect(screen.getByRole("radio", { name: "后台提取" })).toHaveProperty("disabled", true);
    expect(screen.getByRole("radio", { name: "发信给会话", checked: true })).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "取消" }));
    expect(api.sendSummaryDelegation).not.toHaveBeenCalled();

    fireEvent.click(trigger);
    fireEvent.click(screen.getByRole("radio", { name: "发信给会话" }));
    const send = screen.getByRole("button", { name: "发送提取请求" });
    for (const [name, id] of [["原项目", "p1"], ["整理项目", "p2"]]) {
      const project = screen.getByRole("button", { name: /^收件项目/ });
      await waitFor(() => expect(project).toHaveProperty("disabled", false));
      fireEvent.click(project);
      fireEvent.click(screen.getByRole("option", { name }));
      expect(send).toHaveProperty("disabled", true);
      const session = screen.getByRole("button", { name: /^收件会话/ });
      await waitFor(() => expect(session).toHaveProperty("disabled", false));
      fireEvent.click(session);
      fireEvent.click(screen.getByRole("option", { name: id + " 对话" }));
    }
    fireEvent.click(send);
    await screen.findByText("投递失败");
    fireEvent.click(send);
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    expect(api.sendSummaryDelegation).toHaveBeenCalledWith("project", "p1", "regenerate", "p2-recipient");
    const status = await screen.findByText(/已读，待提交/);
    expect(status.textContent).toContain("p2 对话");
    vi.mocked(api.latestSummaryDelegation).mockResolvedValue({
      message_id: "letter", recipient: "p2-recipient", title: "p2 对话", state: "saved", error: null,
    });
    act(() => notifyDataChanged([]));
    expect(await screen.findByText(/最近委托.*摘要已保存/)).toBeTruthy();
    expect(api.regenerateProjectContext).not.toHaveBeenCalled();
    expect(api.updateProjectContext).not.toHaveBeenCalled();
  });

  it("shows live summary progress for the current project while preserving its existing summary", async () => {
    vi.mocked(api.getProjectDetail).mockResolvedValue(mockDetail());
    const view = await api.getProjectContextState("p1");
    vi.mocked(api.getProjectContextState).mockResolvedValue({
      ...view,
      summary: { items: [{ id: "existing", title: "已有项目摘要", description: "", details: [] }] },
    });
    const operation: OperationStatus = {
      id: "project-update", kind: "summary", state: "running", agent: null,
      targets: [{ kind: "project", id: "p1" }],
      project_summary_progress: { processed: 0, remaining: 2, summary_saved: false },
    };
    vi.mocked(api.getOperationStatus).mockResolvedValue([
      { ...operation, id: "other-update", targets: [{ kind: "project", id: "other" }] },
      operation,
    ]);
    const first = render(<ProjectDetail projectId="p1" navigate={navigate} />);
    await screen.findByText("已处理 0 个会话，剩余 2 个");
    expect(screen.getByText("已有项目摘要")).toBeTruthy();

    operation.project_summary_progress = { processed: 1, remaining: 1, summary_saved: false };
    await act(() => refreshOperationStatus(true));
    await screen.findByText("已处理 1 个会话，剩余 1 个");

    first.unmount();
    render(<ProjectDetail projectId="p1" navigate={navigate} />);
    await screen.findByText("已处理 1 个会话，剩余 1 个");
    operation.project_summary_progress = { processed: 2, remaining: 0, summary_saved: false };
    await act(() => refreshOperationStatus(true));
    await screen.findByText("正在汇总项目摘要");

    vi.mocked(api.getProjectContextState).mockResolvedValue({
      ...view, pending: false, pending_session_summaries: 0, pending_sessions: 0,
      summary: { items: [{ id: "new", title: "新项目摘要", description: "", details: [] }] },
    });
    operation.project_summary_progress = { processed: 2, remaining: 0, summary_saved: true };
    await act(() => refreshOperationStatus(true));
    await screen.findByText("项目摘要已保存");
    await screen.findByText("新项目摘要");

    vi.mocked(api.getOperationStatus).mockResolvedValue([]);
    await act(() => refreshOperationStatus(true));
    expect(screen.queryByText("项目摘要已保存")).toBeNull();
    expect(screen.getByText("新项目摘要")).toBeTruthy();
  });

  it("adds skills to this project from the card", async () => {
    vi.mocked(api.getProjectDetail).mockResolvedValue(mockDetail());
    const inventory: SkillInventory = {
      locations: [],
      resources: [
        { id: "review", name: "review", description: "Review", path: "/home/test/.agents/skills/review/SKILL.md", locations: [], entry_paths: [], entry_links: [], revision: "r", registered: true, error: null },
        { id: "lint", name: "lint", description: "Lint", path: "/home/test/.agents/skills/lint/SKILL.md", locations: [], entry_paths: [], entry_links: [], revision: "r", registered: true, error: null },
      ],
      warnings: [],
    };
    vi.mocked(api.listSkills).mockResolvedValue({ locations: [], resources: [], warnings: [] });
    vi.mocked(api.listSkillCatalog).mockResolvedValue(inventory);
    vi.mocked(api.enableSkillProjects).mockClear().mockResolvedValue({ message: "Enabled" });
    render(<ProjectDetail projectId="p1" navigate={navigate} />);
    const section = await screen.findByLabelText("技能");
    expect(await within(section).findByText("当前项目还没有启用的技能。")).toBeTruthy();
    fireEvent.click(within(section).getByRole("button", { name: "配置技能" }));
    fireEvent.click(await screen.findByRole("checkbox", { name: /lint/ }));
    fireEvent.click(screen.getByRole("button", { name: "保存" }));
    await waitFor(() => expect(api.enableSkillProjects).toHaveBeenCalledWith(["p1"], "lint"));
  });

  it("opens an skill detail from the project card", async () => {
    vi.mocked(api.getProjectDetail).mockResolvedValue(mockDetail());
    const inventory: SkillInventory = {
      locations: [{ id: "shared", agent: null, scope: "project" as const, path: "/z/main/worktree/.agents/skills", label: "共享 Skills" }],
      resources: [{ id: "review", name: "review", description: "Review", path: "/home/test/.agents/skills/review/SKILL.md", locations: ["shared"], entry_paths: ["/z/main/worktree/.agents/skills/review/SKILL.md"], entry_links: [true], revision: "r", registered: true, error: null }],
      warnings: [],
    };
    vi.mocked(api.listSkills).mockImplementation(async scope => scope.project_id
      ? inventory
      : { locations: [], resources: [], warnings: [] });
    vi.mocked(api.listSkillCatalog).mockResolvedValue(inventory);
    render(<ProjectDetail projectId="p1" navigate={navigate} />);
    const section = await screen.findByLabelText("技能");
    fireEvent.click(within(section).getByRole("button", { name: /review/ }));
    expect(navigate).toHaveBeenLastCalledWith(expect.objectContaining({ view: "skill", resourceId: "review" }));
  });

  it("removes a project skill by unchecking it in the dialog", async () => {
    vi.mocked(api.getProjectDetail).mockResolvedValue(mockDetail());
    const inventory: SkillInventory = {
      locations: [{ id: "shared", agent: null, scope: "project" as const, path: "/z/main/worktree/.agents/skills", label: "共享 Skills" }],
      resources: [{ id: "review", name: "review", description: "Review", path: "/home/test/.agents/skills/review/SKILL.md", locations: ["shared"], entry_paths: ["/z/main/worktree/.agents/skills/review/SKILL.md"], entry_links: [true], revision: "r", registered: true, error: null }],
      warnings: [],
    };
    vi.mocked(api.listSkills).mockImplementation(async scope => scope.project_id
      ? inventory
      : { locations: [], resources: [], warnings: [] });
    vi.mocked(api.listSkillCatalog).mockResolvedValue(inventory);
    vi.mocked(api.disableSkillProjects).mockClear().mockResolvedValue({ message: "Disabled" });
    render(<ProjectDetail projectId="p1" navigate={navigate} />);
    const section = await screen.findByLabelText("技能");
    fireEvent.click(await within(section).findByRole("button", { name: "配置技能" }));
    const checkbox = await screen.findByRole("checkbox", { name: /review/ }) as HTMLInputElement;
    expect(checkbox.checked).toBe(true);
    fireEvent.click(checkbox);
    fireEvent.click(screen.getByRole("button", { name: "保存" }));
    await waitFor(() => expect(api.disableSkillProjects).toHaveBeenCalledWith(["p1"], "review"));
  });

  it("keeps the project skill list visible and other rows interactive after an action", async () => {
    vi.mocked(api.getProjectDetail).mockResolvedValue(mockDetail());
    const inventory: SkillInventory = {
      locations: [{ id: "shared", agent: null, scope: "project" as const, path: "/z/main/worktree/.agents/skills", label: "共享 Skills" }],
      resources: [
        { id: "review", name: "review", description: "Review", path: "/home/test/.agents/skills/review/SKILL.md", locations: ["shared"], entry_paths: ["/z/main/worktree/.agents/skills/review/SKILL.md"], entry_links: [true], revision: "r", registered: true, error: null },
        { id: "lint", name: "lint", description: "Lint", path: "/home/test/.agents/skills/lint/SKILL.md", locations: ["shared"], entry_paths: ["/z/main/worktree/.agents/skills/lint/SKILL.md"], entry_links: [true], revision: "r", registered: true, error: null },
      ],
      warnings: [],
    };
    vi.mocked(api.listSkills).mockImplementation(async scope => scope.project_id
      ? inventory
      : { locations: [], resources: [], warnings: [] });
    let finish!: (value: SkillInventory) => void;
    vi.mocked(api.listSkillCatalog).mockClear()
      .mockResolvedValueOnce(inventory)
      .mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }));
    vi.mocked(api.enableSkillProjects).mockClear().mockResolvedValue({ message: "Enabled" });
    render(<ProjectDetail projectId="p1" navigate={navigate} />);
    const section = await screen.findByLabelText("技能");
    expect(within(section).getByRole("heading", { name: "技能（2）" })).toBeTruthy();
    navigate.mockClear();
    fireEvent.click((await within(section).findAllByRole("button", { name: "补齐" }))[0]);
    await waitFor(() => expect(api.enableSkillProjects).toHaveBeenCalledWith(["p1"], "review"));
    await waitFor(() => expect(api.listSkillCatalog).toHaveBeenCalledTimes(2));
    expect(within(section).queryByText("正在读取技能配置…")).toBeNull();
    const buttons = within(section).getAllByRole("button", { name: "补齐" }) as HTMLButtonElement[];
    expect(buttons[0].disabled).toBe(true);
    expect(buttons[1].disabled).toBe(false);
    await act(async () => { finish(inventory); });
    expect(navigate).not.toHaveBeenCalled();
    fireEvent.click(within(section).getByRole("button", { name: "review" }));
    expect(navigate).toHaveBeenCalledWith(expect.objectContaining({ view: "skill", resourceId: "review" }));
  });

  it("keeps a user-level project Skill read-only", async () => {
    vi.mocked(api.getProjectDetail).mockResolvedValue(mockDetail());
    const userInventory: SkillInventory = {
      locations: [{ id: "u", agent: null, scope: "user" as const, path: "/home/test/.agents/skills", label: "共享 Skills" }],
      resources: [{ id: "review", name: "review", description: "Review", path: "/home/test/.agents/skills/review/SKILL.md", locations: ["u"], entry_paths: ["/home/test/.agents/skills/review/SKILL.md"], entry_links: [true], revision: "r", registered: true, error: null }],
      warnings: [],
    };
    vi.mocked(api.listSkills).mockImplementation(async scope => scope.project_id
      ? { locations: [], resources: [], warnings: [] }
      : userInventory);
    vi.mocked(api.listSkillCatalog).mockResolvedValue(userInventory);
    render(<ProjectDetail projectId="p1" navigate={navigate} />);
    const section = await screen.findByLabelText("技能");
    const row = await within(section).findByRole("button", { name: /review/ });
    expect(within(row).queryByRole("button", { name: /^(补齐|停用)$/ })).toBeNull();
    fireEvent.click(within(section).getByRole("button", { name: "配置技能" }));
    const fixed = await screen.findByRole("checkbox", { name: /review/ }) as HTMLInputElement;
    expect(fixed.checked).toBe(true);
    expect(fixed.disabled).toBe(true);
  });

  it("keeps a referenced project source enabled and unavailable for direct disable", async () => {
    vi.mocked(api.getProjectDetail).mockResolvedValue(mockDetail());
    const userInventory: SkillInventory = {
      locations: [{ id: "u", agent: null, scope: "project" as const, path: "/z/main/worktree/.claude/skills", label: "共享 Skills" }],
      resources: [{ id: "review", name: "review", description: "Review", path: "/z/main/worktree/.claude/skills/review/SKILL.md", locations: ["u"], entry_paths: ["/z/main/worktree/.claude/skills/review/SKILL.md"], entry_links: [false], revision: "r", registered: true, error: null }],
      warnings: [],
    };
    vi.mocked(api.listSkills).mockImplementation(async scope => scope.project_id
      ? userInventory
      : { locations: [], resources: [], warnings: [] });
    vi.mocked(api.listSkillCatalog).mockResolvedValue(userInventory);
    render(<ProjectDetail projectId="p1" navigate={navigate} />);
    const section = await screen.findByLabelText("技能");
    const row = await within(section).findByRole("button", { name: /review/ });
    expect(within(row).queryByRole("button", { name: "停用" })).toBeNull();
    fireEvent.click(within(section).getByRole("button", { name: "配置技能" }));
    const fixed = await screen.findByRole("checkbox", { name: /review/ }) as HTMLInputElement;
    expect(fixed.checked).toBe(true);
    expect(fixed.disabled).toBe(true);
  });

  it("keeps an unregistered project Skill read-only", async () => {
    vi.mocked(api.getProjectDetail).mockResolvedValue(mockDetail());
    const inventory: SkillInventory = {
      locations: [{ id: "shared", agent: null, scope: "project" as const, path: "/z/main/worktree/.agents/skills", label: "共享 Skills" }],
      resources: [{ id: "review", name: "review", description: "Review", path: "/home/test/external/review/SKILL.md", locations: ["shared"], entry_paths: ["/z/main/worktree/.agents/skills/review/SKILL.md"], entry_links: [true], revision: "r", registered: false, error: null }],
      warnings: [],
    };
    vi.mocked(api.listSkills).mockImplementation(async scope => scope.project_id
      ? inventory
      : { locations: [], resources: [], warnings: [] });
    vi.mocked(api.listSkillCatalog).mockResolvedValue(inventory);
    render(<ProjectDetail projectId="p1" navigate={navigate} />);
    const section = await screen.findByLabelText("技能");
    expect(await within(section).findByText("未托管")).toBeTruthy();
    expect(within(section).queryByRole("button", { name: /^(补齐|停用)$/ })).toBeNull();
  });


  it("retains the current summary on extraction failure and does not show an old project's late result", async () => {
    vi.mocked(api.getProjectDetail).mockImplementation(async id => ({...mockDetail(), project: {...mockDetail().project, id, name: id}}));
    vi.mocked(api.getProjectContextState).mockImplementation(async id => ({project_id: id, summary: { items: [{ id: `${id}-item`, title: `${id} 当前结论`, description: "", details: [] }] }, context_revision: 1, updated_at: null, pending: true, pending_sessions: 1, pending_session_summaries: 1, freshness: { refreshed_at: null, pending_messages: 0, history_rewritten_sessions: 0, unknown_coverage_sessions: 0, summary_changed_sessions: 0, scope_changed: false, pending: false },}));
    vi.mocked(api.updateProjectContext).mockRejectedValueOnce("提取失败");
    const {rerender} = render(<ProjectDetail projectId="p1" navigate={navigate} />);
    await screen.findByText("p1 当前结论");
    fireEvent.click(screen.getByRole("button", {name: "更新摘要"}));
    await screen.findByText(/使用 Codex/);
    fireEvent.click(screen.getByRole("button", { name: "开始后台提取" }));
    await screen.findByRole("alert");
    expect(screen.getByText("p1 当前结论")).toBeTruthy();
    let finish!: (value: Awaited<ReturnType<typeof api.updateProjectContext>>) => void;
    vi.mocked(api.updateProjectContext).mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }));
    fireEvent.click(screen.getByRole("button", {name: "更新摘要"}));
    await screen.findByText(/使用 Codex/);
    fireEvent.click(screen.getByRole("button", { name: "开始后台提取" }));
    await waitFor(() => expect(api.updateProjectContext).toHaveBeenCalledTimes(2));
    rerender(<ProjectDetail projectId="p2" navigate={navigate} />);
    await screen.findByText("p2 当前结论");
    finish({project_id: "p1", status: "partial", context_revision: 1, updated_sessions: [], skipped_session_ids: [], failed_sessions: [{session_id: "s1", error: "旧项目结果"}], remaining_pending: 1, remaining_session_summaries: 1,});
    await waitFor(() => expect(screen.queryByText(/旧项目结果/)).toBeNull());
    expect(screen.getByText("p2 当前结论")).toBeTruthy();
  });

});

it("cleans missing unused directory registrations only after confirmation and refreshes the project", async () => {
  const detail = mockDetail();
  detail.workspace_paths[0].exists = false;
  vi.mocked(api.getProjectDetail).mockResolvedValue(detail);
  vi.mocked(api.cleanMissingProjectPaths).mockRejectedValueOnce(new Error("清理暂时失败"))
    .mockImplementationOnce(async () => {
      vi.mocked(api.getProjectDetail).mockResolvedValue({ ...detail, workspace_paths: [detail.workspace_paths[1]] });
      return 1;
    });
  render(<ProjectDetail projectId="p1" navigate={navigate} />);
  fireEvent.click(await screen.findByRole("button", { name: "清理失效目录" }));
  expect(screen.getByRole("dialog", { name: "清理失效目录？" }).textContent).toContain("1 个缺失且没有会话引用");
  expect(api.cleanMissingProjectPaths).not.toHaveBeenCalled();
  fireEvent.click(screen.getByRole("button", { name: "取消" }));
  expect(screen.queryByRole("dialog")).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "清理失效目录" }));
  fireEvent.click(screen.getByRole("button", { name: "清理" }));
  await waitFor(() => expect(screen.getByRole("button", { name: "清理" })).toHaveProperty("disabled", false));
  expect(screen.getByRole("dialog", { name: "清理失效目录？" })).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: "清理" }));
  await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  expect(api.cleanMissingProjectPaths).toHaveBeenCalledWith("p1");
  expect(screen.getByRole("heading", { name: "工作目录（1）" })).toBeTruthy();
  expect(screen.getByRole("button", { name: /^Session 1/ })).toBeTruthy();
  expect(screen.queryByRole("button", { name: "清理失效目录" })).toBeNull();
});

it("keeps missing directories referenced by archived sessions out of the cleanup action", async () => {
  const detail = mockDetail();
  detail.workspace_paths[1].exists = false;
  detail.sessions[0].archived_at = "2026-11-08T00:00:00Z";
  vi.mocked(api.getProjectDetail).mockResolvedValue(detail);
  render(<ProjectDetail projectId="p1" navigate={navigate} />);
  await screen.findByRole("heading", { name: "工作目录（2）" });
  expect(screen.getByRole("button", { name: /main.*worktree/ })).toBeTruthy();
  expect(screen.queryByRole("button", { name: "清理失效目录" })).toBeNull();
});

it("opens project files inside the existing details sidebar and restores project properties", async () => {
  vi.mocked(api.getProjectDetail).mockResolvedValue(mockDetail());
  vi.mocked(api.listProjectFiles).mockResolvedValue({ entries: [], next_cursor: null });
  render(<ProjectDetail projectId="p1" navigate={navigate} />);
  const launcher = await screen.findByRole("button", { name: "浏览文件" });
  expect(api.listProjectFiles).not.toHaveBeenCalled();
  fireEvent.click(launcher);
  const side = screen.getByRole("complementary", { name: "详情栏" });
  expect(await within(side).findByText("空目录")).toBeTruthy();
  fireEvent.click(within(side).getByRole("button", { name: "详情" }));
  expect(within(side).getByRole("heading", { name: "属性" })).toBeTruthy();
});
