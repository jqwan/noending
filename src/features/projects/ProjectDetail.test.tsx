import { clearReadResources } from "../../hooks/readResource";
import { viewState } from "../../hooks/useViewState";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import ProjectDetail from "./ProjectDetail";
import { cleanupItemWorktree, listItemWorktrees } from "./itemWorktrees";
import { clearProjectDetailCache } from "./projectDetailCache";
import SkillScopeConfig from "../skills/SkillScopeConfig";
import { api } from "../../api";
import type { SkillInventory, ProjectDetailData } from "../../types";

vi.mock("../../api", () => ({
  api: {
    getOperationStatus: vi.fn().mockResolvedValue([]),
    getSessionTerminalStates: vi.fn(),
    getProjectDetail: vi.fn(),
    getProjectFileRoots: vi.fn(),
    listProjectFiles: vi.fn(),
    readProjectFile: vi.fn(),
    refreshProjectPaths: vi.fn(),
    openPath: vi.fn(),
    listSkills: vi.fn().mockResolvedValue({ resources: [], locations: [], warnings: [] }),
    listSkillCatalog: vi.fn().mockResolvedValue({ resources: [], locations: [], warnings: [] }),
    enableSkillProjects: vi.fn(),
    disableSkillProjects: vi.fn(),
    listProjectCards: vi.fn(),
    listSessions: vi.fn(),
    taskWrite: vi.fn(),
    renameProject: vi.fn(),
    cleanMissingProjectPaths: vi.fn(),
    getToolStatus: vi.fn(),
    continueSessionDesktop: vi.fn(),
    listGuideFiles: vi.fn().mockResolvedValue([]),
    applyGuideTemplate: vi.fn(),
    revealGuideFile: vi.fn().mockResolvedValue(undefined),
    listAgentTemplates: vi.fn(),
    saveSessionSchedule: vi.fn(),
    setSessionScheduleEnabled: vi.fn(),
    archiveProject: vi.fn(),
    projectDeletionImpact: vi.fn(),
    deleteProjectsPermanently: vi.fn(),
  },
}));

vi.mock("./itemWorktrees", () => ({
  listItemWorktrees: vi.fn(),
  cleanupItemWorktree: vi.fn(),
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
  vi.mocked(listItemWorktrees).mockReset().mockResolvedValue([]);
  vi.mocked(cleanupItemWorktree).mockReset().mockResolvedValue(undefined);
  localStorage.clear();
  viewState.clear();
  clearReadResources();
  clearProjectDetailCache();
  navigate.mockReset();
  vi.mocked(api.listGuideFiles).mockReset().mockResolvedValue([]);
  vi.mocked(api.applyGuideTemplate).mockReset();
  vi.mocked(api.getOperationStatus).mockReset().mockResolvedValue([]);
  vi.mocked(api.getSessionTerminalStates).mockReset().mockImplementation(async ids => Object.fromEntries(
    ids.map(id => [id, { available: true, reason: null }]),
  ));
  vi.mocked(api.listSkills).mockReset().mockResolvedValue({ resources: [], locations: [], warnings: [] });
  vi.mocked(api.listSkillCatalog).mockReset().mockResolvedValue({ resources: [], locations: [], warnings: [] });
  vi.mocked(api.getProjectDetail).mockReset();
  vi.mocked(api.listProjectFiles).mockReset();
  vi.mocked(api.readProjectFile).mockReset();
  vi.mocked(api.refreshProjectPaths).mockReset().mockResolvedValue({ refreshed: false, moved_to: null, failed: 0 });
  vi.mocked(api.listAgentTemplates).mockReset().mockResolvedValue({ templates: [], unreadable_templates: [] });
  vi.mocked(api.saveSessionSchedule).mockReset();
  vi.mocked(api.setSessionScheduleEnabled).mockReset();
  vi.mocked(api.archiveProject).mockReset();
  vi.mocked(api.projectDeletionImpact).mockReset().mockResolvedValue({ revision:"v1", delete_tasks:[], unlink_tasks:[] });
  vi.mocked(api.deleteProjectsPermanently).mockReset();
  vi.mocked(api.listProjectCards).mockReset().mockResolvedValue([]);
  vi.mocked(api.taskWrite).mockReset();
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
    workspace_path_id: "wp-linked",
  } };
}

describe("ProjectDetail", () => {
  it("marks item worktrees and offers cleanup only for inactive ones", async () => {
    vi.mocked(api.getProjectDetail).mockResolvedValue(mockDetail());
    vi.mocked(listItemWorktrees).mockResolvedValue([
      { root_id: "wp-main", path: "/z/main/worktree", branch: "noending/active",
        base_commit: "abc", item_id: "i1", session_id: "s1", active: true, reason: null },
      { root_id: "wp-linked", path: "/a/linked/worktree", branch: "noending/old",
        base_commit: "abc", item_id: "i2", session_id: null, active: false,
        cleanup_status: "modified", reason: "先提交或保留目录中的修改" },
    ]);
    render(<ProjectDetail projectId="p1" navigate={navigate} />);

    const paths = within(await screen.findByRole("region", { name: "工作目录" }));
    expect(await paths.findAllByText("临时工作树")).toHaveLength(2);
    expect(paths.getByText("执行中")).toBeTruthy();
    expect(paths.getByText("未提交修改")).toBeTruthy();
    expect(paths.getByText("先提交或保留目录中的修改")).toBeTruthy();
    expect(paths.queryByText("待清理")).toBeNull();
    fireEvent.click(paths.getByRole("button", { name: "清理临时工作树" }));
    const dialog = within(screen.getByRole("dialog", { name: "清理临时工作树？" }));
    expect(dialog.getByText("/a/linked/worktree")).toBeTruthy();
    fireEvent.click(dialog.getByRole("button", { name: "清理" }));
    await waitFor(() => expect(cleanupItemWorktree).toHaveBeenCalledWith("p1", "wp-linked"));
    await waitFor(() => expect(screen.queryByRole("dialog", { name: "清理临时工作树？" })).toBeNull());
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

  it("shows all agent sessions and associated directories together from either entrance", async () => {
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
    expect(screen.queryByRole("group", { name: "项目子页" })).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "属性", expanded: false }));
    expect(screen.getByText("Git 项目")).toBeTruthy();
    expect(screen.getByRole("region", { name: "关联目录" })).toBeTruthy();
    await act(async () => rerender(<ProjectDetail projectId="p1" navigate={navigate} fromAgents />));
    expect(screen.getByRole("region", { name: "关联任务" })).toBeTruthy();
    expect(screen.getByRole("button", { name: "新建任务" })).toBeTruthy();
    const archive = within(screen.getByRole("region", { name: "档案" }));
    expect(archive.getByRole("heading", { name: "档案" })).toBeTruthy();
    expect(archive.getByRole("button", { name: "复制智能体 ID" })).toBeTruthy();
    expect(archive.getByText(detail.agent.id)).toBeTruthy();
    expect(archive.getByText("创建时间").closest("dt")?.nextElementSibling?.querySelector("time")?.dateTime)
      .toBe("2026-10-01T00:00:00Z");
    expect(archive.getByText("最近活跃时间").closest("dt")?.nextElementSibling?.querySelector("time")?.dateTime)
      .toBe("2026-11-01T12:00:00Z");
    expect(archive.queryByText("运行指南")).toBeNull();
    expect(archive.getByText("/a/linked/worktree")).toBeTruthy();
    expect(archive.getByText("目录不存在")).toBeTruthy();
    expect(archive.getByRole("button", { name: "复制档案目录" })).toBeTruthy();
    expect(archive.queryByRole("button", { name: "打开档案目录" })).toBeNull();
    expect(screen.getByTitle("/z/main/worktree")).toBeTruthy();
    expect(screen.getByRole("region", { name: "技能" })).toBe(skills);
    const sessions = screen.getByRole("region", { name: "会话" });
    expect(within(sessions).getByRole("button", { name: "档案会话" })).toBeTruthy();
    const worktreeSession = within(sessions).getByRole("button", { name: "Session 1" });
    expect(within(worktreeSession).getByText("/z/main/worktree")).toBeTruthy();
    fireEvent.click(worktreeSession);
    expect(navigate).toHaveBeenLastCalledWith(expect.objectContaining({view: "session", sessionId: detail.sessions[0].id}));
    expect(screen.getByRole("region", { name: "AGENTS.md" })).toBeTruthy();
    expect(screen.queryByRole("region", { name: "所属项目" })).toBeNull();
    const restored = agentProject();
    restored.sessions = [];
    vi.mocked(api.getProjectDetail).mockResolvedValue(restored);
    await act(async () => { window.dispatchEvent(new Event("noending:sync")); });
    expect(archive.getByText("暂无活跃记录")).toBeTruthy();
    fireEvent.click(archive.getByRole("button", { name: "打开档案目录" }));
    expect(api.openPath).toHaveBeenCalledWith("/a/linked/worktree");
    fireEvent.click(within(sessions).getByRole("button", { name: "新建会话" }));
    expect(navigate).toHaveBeenLastCalledWith({ view: "new-session", projectId: "p1", preferArchive: true });
    expect(screen.getByRole("button", { name: "新建会话" })).toBe(newSessionBtn);
  });

  it("shows agent sessions without user mail actions", async () => {
    const detail = agentProject();
    const session = detail.sessions[1];
    detail.sessions.push(
      { ...session, id: "archived", title: "已归档会话", archived_at: "2026-10-01T00:00:00Z" },
      { ...session, id: "same-title" },
    );
    vi.mocked(api.getProjectDetail).mockResolvedValue(detail);
    render(<ProjectDetail projectId="p1" navigate={navigate} fromAgents />);
    const list = within(await screen.findByRole("region", { name: "会话" }));
    expect(list.queryByRole("button",{ name:/写信/ })).toBeNull();
  });

  it("creates the missing agent guide from a versioned template without an editor", async () => {
    const detail = agentProject();
    const missing = { filename: "AGENTS.md", path: "/agents/one/AGENTS.md", preset: "默认指南",
      state: "missing" as const, content: "", revision: null };
    const content = "### 复核流程\n\n- 验证交付物";
    vi.mocked(api.listGuideFiles).mockResolvedValue([missing]);
    vi.mocked(api.getProjectDetail).mockResolvedValue({
      ...detail, agent: { ...detail.agent, agents: missing },
    });
    vi.mocked(api.listAgentTemplates).mockResolvedValue({
      templates: [
        { id: "default", revision: "v1", name: "未填写模板", documents: { agents: null } },
        { id: "review", revision: "v1", name: "验收模板", documents: { agents: content } },
      ], unreadable_templates: [],
    });
    const file = { ...missing, ...detail.agent.agents, content };
    vi.mocked(api.applyGuideTemplate).mockImplementation(async () => {
      vi.mocked(api.getProjectDetail).mockResolvedValue({ ...detail, agent: { ...detail.agent, agents: file } });
      return { status: "applied", file };
    });
    render(<ProjectDetail projectId="p1" navigate={navigate} fromAgents />);
    const card = within(await screen.findByRole("region", { name: "AGENTS.md" }));
    expect(screen.getAllByRole("region", { name: /\.md$/ })).toHaveLength(1);
    expect(card.queryByRole("button", { name: "编辑 AGENTS.md" })).toBeNull();
    fireEvent.click(await card.findByRole("button", { name: "选择运行指南模板" }));
    const picker = within(await screen.findByRole("dialog", { name: "选择运行指南模板" }));
    fireEvent.click(await picker.findByRole("radio", { name: "验收模板" }));
    expect(picker.queryByRole("radio", { name: "未填写模板" })).toBeNull();
    expect(picker.getByRole("heading", { name: "复核流程" })).toBeTruthy();
    expect(api.applyGuideTemplate).not.toHaveBeenCalled();
    fireEvent.click(picker.getByRole("button", { name: "替换" }));
    expect(api.applyGuideTemplate).toHaveBeenCalledWith({ kind: "agent", project_id: "p1" }, missing.path,
      null, "replace", { id: "review", revision: "v1" });
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    expect(card.getByRole("heading", { name: "复核流程" })).toBeTruthy();
    expect(card.queryByRole("textbox")).toBeNull();
  });

  it.each([true, false])("checks the selected project file against the preview on replace (confirm %s)", async confirm => {
    const main = { filename: "AGENTS.md", path: "/z/main/worktree/AGENTS.md", preset: "预置内容",
      state: "current" as const, content: "原文", revision: "v1" };
    const linked = { ...main, path: "/a/linked/worktree/AGENTS.md", state: "missing" as const, revision: null, content: "" };
    const latest = { ...main, path: linked.path, revision: "v2", content: "外部内容" };
    const scope = { kind: "project", project_id: "p1" };
    vi.mocked(api.getProjectDetail).mockResolvedValue(mockDetail());
    vi.mocked(api.listGuideFiles).mockResolvedValue([linked, main]);
    vi.mocked(api.applyGuideTemplate)
      .mockResolvedValueOnce({ status: "conflict", file: latest })
      .mockResolvedValueOnce({ status: "applied", file: { ...latest, revision: "v3", content: main.preset } });
    render(<ProjectDetail projectId="p1" navigate={navigate} />);
    const card = within(await screen.findByRole("region", { name: "运行指南" }));
    fireEvent.click(card.getByRole("button", { name: "运行指南" }));
    expect(card.queryByRole("textbox")).toBeNull();
    expect(card.getByText("原文")).toBeTruthy();
    fireEvent.click(card.getByRole("button", { name: /^指南文件/ }));
    fireEvent.click(screen.getByRole("option", { name: linked.path }));
    expect(card.getByText("尚未创建运行指南。")).toBeTruthy();
    fireEvent.click(card.getByRole("button", { name: "选择运行指南模板" }));
    fireEvent.click(await screen.findByRole("radio", { name: "预置指南" }));
    vi.mocked(api.listGuideFiles).mockResolvedValue([latest, main]);
    fireEvent.focus(window);
    await card.findByText("外部内容");
    fireEvent.click(screen.getByRole("button", { name: "替换" }));
    const dialog = within(await screen.findByRole("dialog", { name: "文件已变化" }));
    expect(api.applyGuideTemplate).toHaveBeenCalledWith(scope, linked.path, null, "replace", null);
    fireEvent.click(dialog.getByRole("button", { name: confirm ? "确认替换" : "取消" }));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    expect(api.applyGuideTemplate).toHaveBeenCalledTimes(confirm ? 2 : 1);
    if (confirm) expect(api.applyGuideTemplate).toHaveBeenLastCalledWith(scope, linked.path, "v2", "replace", null);
    expect(card.getByText(confirm ? "预置内容" : "外部内容")).toBeTruthy();
  });

  it("shows archived project guides read-only", async () => {
    const detail = mockDetail();
    detail.project.visibility = "archived";
    vi.mocked(api.getProjectDetail).mockResolvedValue(detail);
    vi.mocked(api.listGuideFiles).mockResolvedValue([{ path: "/z/main/worktree/AGENTS.md", filename: "AGENTS.md",
      preset: null, content: "已归档项目指南", state: "current", revision: "v1" }]);
    render(<ProjectDetail projectId="p1" navigate={navigate} />);
    const card = within(await screen.findByRole("region", { name: "运行指南" }));
    fireEvent.click(card.getByRole("button", { name: "运行指南" }));
    expect(card.getByText("已归档项目指南")).toBeTruthy();
    expect(card.queryByRole("button", { name: "编辑 AGENTS.md" })).toBeNull();
    expect(card.queryByRole("button", { name: "选择运行指南模板" })).toBeNull();
  });

  it.each(["档案目录不存在", "无权访问档案目录"])("keeps the registered path visible for %s", async archive_error => {
    const detail = agentProject();
    vi.mocked(api.getProjectDetail).mockResolvedValue({
      ...detail,
      agent: { ...detail.agent, archive_error, agents: { content: "", state: "unavailable", revision: null } },
      workspace_paths: detail.workspace_paths.map(path =>
        path.id === detail.agent.workspace_path_id ? { ...path, exists: archive_error !== "档案目录不存在" } : path),
    });
    render(<ProjectDetail projectId="p1" navigate={navigate} fromAgents />);

    const archive = within(await screen.findByRole("region", { name: "档案" }));
    expect(archive.queryByRole("button", { name: "打开档案目录" })).toBeNull();
    expect(archive.queryByRole("button", { name: "修复档案" })).toBeNull();
    expect(archive.getByText("/a/linked/worktree")).toBeTruthy();
    expect(archive.getByText(archive_error)).toBeTruthy();
  });

  it("uses project deletion and returns to the originating archive filter", async () => {
    const detail = agentProject();
    const archived = { ...detail, sessions: [], project: { ...detail.project, visibility: "archived" as const } };
    vi.mocked(api.getProjectDetail).mockResolvedValue(detail);
    vi.mocked(api.archiveProject).mockImplementation(async () => {
      vi.mocked(api.getProjectDetail).mockResolvedValue(archived);
      return archived.project;
    });
    vi.mocked(api.deleteProjectsPermanently).mockResolvedValue({ warnings: [] });
    render(<ProjectDetail projectId="p1" navigate={navigate} fromAgents />);
    fireEvent.click(await screen.findByRole("button", { name: "更多操作" }));
    fireEvent.click(await screen.findByRole("menuitem", { name: "归档项目" }));
    fireEvent.click(await screen.findByRole("button", { name: "更多操作" }));
    fireEvent.click(await screen.findByRole("menuitem", { name: "永久删除项目" }));
    expect(screen.getByText(/档案目录及其中的文件也会永久删除/)).toBeTruthy();
    expect(api.deleteProjectsPermanently).not.toHaveBeenCalled();
    expect(api.projectDeletionImpact).toHaveBeenCalledWith(["p1"]);
    await screen.findByText("无关联任务。");
    fireEvent.click(screen.getByRole("button", { name: "永久删除" }));
    await waitFor(() => expect(navigate).toHaveBeenCalledWith({ view: "projects", scope: "archived", agentOnly: true }));
    expect(api.deleteProjectsPermanently).toHaveBeenCalledWith(["p1"], { revision:"v1", delete_tasks:[], unlink_tasks:[] }, { view: "projects", scope: "archived", agentOnly: true });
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
    fireEvent.click(screen.getByRole("button", { name: "更多操作" }));
    expect(screen.getByRole("menuitem", { name: "归档项目" })).toBeTruthy();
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

  it.each([false,true])("creates a task in this project and refreshes its associated task list (agent=%s)", async isAgent => {
    const d = isAgent ? agentProject() : mockDetail();
    // A missing directory does not block creation while another still exists.
    d.workspace_paths[0].exists = false;
    vi.mocked(api.listProjectCards).mockResolvedValue([{
      id: "p1", name: "Test Project", kind: "single_directory", visibility: "normal", is_agent: isAgent,
      path_count: 2, missing_path_count: 1, search_paths: ["/z/main/worktree"], representative_paths: ["/z/main/worktree"],
      name_customized: false, workstream_count: 0, session_count: 0,
      last_activity_at: null, updated_at: "",
    }]);
    vi.mocked(api.getProjectDetail).mockImplementation(async () => ({ ...d }));
    vi.mocked(api.taskWrite).mockImplementation(async () => {
      const task = { id: "task-created", title: "从项目新建的任务", description: "",
        visibility: "normal" as const, created_at: "", updated_at: "" };
      d.workstreams = [{ workstream: task }];
      return task;
    });
    render(<ProjectDetail projectId="p1" navigate={navigate} />);
    fireEvent.click(await screen.findByRole("button", { name: "新建任务" }));
    expect(screen.getByRole("dialog", { name: "新建任务" })).toBeTruthy();
    await screen.findByRole("button", { name: "移除项目 Test Project" });
    screen.getByRole("button", { name: "添加关联项目" });
    fireEvent.change(screen.getByRole("textbox", { name: "标题" }), { target: { value: "从项目新建的任务" } });
    fireEvent.submit(screen.getByRole("textbox", { name: "标题" }).closest("form")!);
    await waitFor(() => expect(api.taskWrite).toHaveBeenCalledWith("task_create",expect.objectContaining({title:"从项目新建的任务",project_ids:["p1"]}),expect.any(String)));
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

    await act(async () => { fireEvent.click(continueBtn); });
    expect(api.continueSessionDesktop).toHaveBeenCalledWith("s1");
    // Row click should NOT have navigated to session detail
    expect(navigate).not.toHaveBeenCalled();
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

  function showReviewSkill(scope: "project" | "user", directory: string, source: string, registered = true) {
    vi.mocked(api.getProjectDetail).mockResolvedValue(mockDetail());
    const entry = directory + "/review/SKILL.md";
    const inventory: SkillInventory = {
      locations: [{ id: "shared", agent: null, scope, path: directory, label: "共享 Skills" }],
      resources: [{
        id: "review", name: "review", description: "Review", path: source, locations: ["shared"],
        entry_paths: [entry], entry_links: [entry !== source], revision: "r", registered, error: null,
      }],
      warnings: [],
    };
    vi.mocked(api.listSkills).mockImplementation(async query =>
      Boolean(query.project_id) === (scope === "project") ? inventory : { locations: [], resources: [], warnings: [] });
    vi.mocked(api.listSkillCatalog).mockResolvedValue(inventory);
    render(<ProjectDetail projectId="p1" navigate={navigate} />);
    return screen.findByLabelText("技能");
  }

  const projectSkills = "/z/main/worktree/.agents/skills";
  const userSkills = "/home/test/.agents/skills";
  const reviewSource = userSkills + "/review/SKILL.md";

  it("removes a project skill by unchecking it in the dialog", async () => {
    vi.mocked(api.disableSkillProjects).mockClear().mockResolvedValue({ message: "Disabled" });
    const section = await showReviewSkill("project", projectSkills, reviewSource);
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

  it.each([
    ["user", userSkills, reviewSource],
    ["project", "/z/main/worktree/.claude/skills", "/z/main/worktree/.claude/skills/review/SKILL.md"],
  ] as const)("keeps a %s source enabled and read-only", async (scope, directory, source) => {
    const section = await showReviewSkill(scope, directory, source);
    const row = await within(section).findByRole("button", { name: /review/ });
    expect(within(row).queryByRole("button", { name: /^(补齐|停用)$/ })).toBeNull();
    fireEvent.click(within(section).getByRole("button", { name: "配置技能" }));
    const fixed = await screen.findByRole("checkbox", { name: /review/ }) as HTMLInputElement;
    expect(fixed.checked).toBe(true);
    expect(fixed.disabled).toBe(true);
  });

  it("keeps an unregistered project Skill read-only", async () => {
    const section = await showReviewSkill("project", projectSkills, "/home/test/external/review/SKILL.md", false);
    expect(await within(section).findByText("未托管")).toBeTruthy();
    expect(within(section).queryByRole("button", { name: /^(补齐|停用)$/ })).toBeNull();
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
  const launcher = await screen.findByRole("button", { name: "文件" });
  expect(api.listProjectFiles).not.toHaveBeenCalled();
  fireEvent.click(launcher);
  const side = screen.getByRole("complementary", { name: "详情栏" });
  expect(await within(side).findByText("空目录")).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: "资料" }));
  expect(within(side).getByRole("heading", { name: "属性" })).toBeTruthy();
});

it("shows task branches, opens the linked task and locates its files before confirming cleanup", async () => {
  const detail = mockDetail();
  detail.workstreams = [{workstream:{id:"t",title:"合并接口",description:"",created_at:"",updated_at:"",visibility:"normal"}}];
  vi.mocked(api.getProjectDetail).mockResolvedValue(detail);
  vi.mocked(api.listProjectFiles).mockResolvedValue({ entries: [], next_cursor: null });
  vi.mocked(listItemWorktrees).mockResolvedValue([{
    root_id:"wp-linked", path:"/a/linked/worktree", project_id:"p1", branch:"api", target:"main",
    item_id:"", task_ids:["t"], session_id:null, active:false, state:"pending_merge",
    cleanup_status:"pending_merge", ahead:3, dirty:true,
  }]);
  render(<ProjectDetail projectId="p1" navigate={navigate} />);
  const paths = within(await screen.findByRole("region", {name:"工作目录"}));
  await paths.findByText("任务工作树");
  expect(paths.getAllByText("待合并")).toHaveLength(1);
  paths.getByTitle("api → main");
  paths.getByText("领先 3 · 有未提交修改");
  fireEvent.click(paths.getByRole("button", {name:"合并接口"}));
  expect(navigate).toHaveBeenCalledWith({view:"workstream",workstreamId:"t",initialTitle:"合并接口"});
  fireEvent.click(paths.getByRole("button", {name:"在文件面板查看 /a/linked/worktree"}));
  await screen.findByText("空目录");
  expect(vi.mocked(api.listProjectFiles).mock.calls.map(call => call[1])).toEqual(["wp-linked"]);
  fireEvent.click(screen.getByRole("button", {name:"资料"}));
  fireEvent.click(paths.getByRole("button", {name:"清理任务工作树"}));
  const dialog = within(screen.getByRole("dialog", {name:"清理任务工作树？"}));
  expect(dialog.getByText(/不会强制删除用户文件/)).toBeTruthy();
  expect(cleanupItemWorktree).not.toHaveBeenCalled();
  fireEvent.click(dialog.getByRole("button", {name:"清理"}));
  await waitFor(() => expect(cleanupItemWorktree).toHaveBeenCalledWith("p1","wp-linked"));
  await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
});

it("opens only the requested root before project details and defers other worktrees until needed", async () => {
  const detail = mockDetail();
  let finish!: (data: ProjectDetailData) => void;
  vi.mocked(api.getProjectFileRoots).mockResolvedValue(detail);
  vi.mocked(api.getProjectDetail).mockReturnValue(new Promise(resolve => { finish = resolve; }));
  vi.mocked(api.listProjectFiles).mockResolvedValue({entries:[], next_cursor:null});
  render(<ProjectDetail projectId="p1" fileRootId="wp-linked" navigate={navigate} />);
  const tree = await screen.findByText("空目录");
  await act(async () => { finish(detail); });
  expect(screen.getByText("空目录")).toBe(tree);
  expect(api.getProjectDetail).toHaveBeenCalledOnce();
  expect(listItemWorktrees).not.toHaveBeenCalled();
  expect(api.refreshProjectPaths).not.toHaveBeenCalled();
  expect(vi.mocked(api.listProjectFiles).mock.calls.map(call => call[1])).toEqual(["wp-linked"]);
  fireEvent.click(screen.getByRole("button", { name:"资料" }));
  await waitFor(() => expect(listItemWorktrees).toHaveBeenCalledOnce());
  expect(api.refreshProjectPaths).toHaveBeenCalledWith("p1",false);
  fireEvent.click(screen.getByRole("button", {name:"在文件面板查看 /z/main/worktree"}));
  await waitFor(() => expect(api.listProjectFiles).toHaveBeenLastCalledWith("p1","wp-main",[],null));
});
