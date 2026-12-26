import { deferred } from "../../test/deferred";
import { detail, session } from "./sessionFixtures";
import { clearReadResources } from "../../hooks/readResource";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import SessionDetailView, { sessionDetailCache } from "./SessionDetailView";
import { api } from "../../api";
import { invoke } from "@tauri-apps/api/core";
import { viewState } from "../../hooks/useViewState";
import type {
  LocalDeletePreview,
  SessionDetail,
  SessionPermissions,
} from "../../types";

vi.mock("../../api", () => ({
  api: {
    getOperationStatus: vi.fn().mockResolvedValue([]),
    listSessionSchedules: vi.fn().mockResolvedValue([]),
    mailboxList: vi.fn().mockResolvedValue({items:[],total:0,unread:0,next_cursor:null}),
    getSessionTerminalStates: vi.fn(async (ids: string[]) => Object.fromEntries(ids.map(id => [id, { available: true, reason: null }]))),
    terminalList: vi.fn().mockResolvedValue([]),
    getToolStatus: vi.fn().mockResolvedValue({}),
    launchEmbeddedResume: vi.fn(), launchExternalResume: vi.fn(),
    continueSessionDesktop: vi.fn(),
    getSessionDetail: vi.fn(),
    getSessionPermissions: vi.fn(),
    getProjectFileRoots: vi.fn(),
    listProjectFiles: vi.fn(),
    revealSessionSource: vi.fn(),
    revealSessionMemberSource: vi.fn(),
    listProjects: vi.fn().mockResolvedValue([]),
    listProjectCards: vi.fn(), taskWrite: vi.fn(),
    archiveSession: vi.fn(),
    restoreSession: vi.fn(),
    getSessionLocalDeletePreview: vi.fn(),
    permanentlyDeleteSession: vi.fn(),
    refreshSession: vi.fn().mockResolvedValue({ queued: true }),
  },
}));
vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));

const originalClipboard = navigator.clipboard;
beforeEach(() => {
  clearReadResources();
  vi.resetAllMocks();
  vi.mocked(invoke).mockResolvedValue([] as never);
  vi.mocked(api.getOperationStatus).mockResolvedValue([]);
  vi.mocked(api.getSessionTerminalStates).mockImplementation(async ids => Object.fromEntries(ids.map(id => [id, { available: true, reason: null }])));
  vi.mocked(api.terminalList).mockResolvedValue([]);
  vi.mocked(api.mailboxList).mockResolvedValue({items:[],total:0,unread:0,next_cursor:null});
  vi.mocked(api.getToolStatus).mockResolvedValue({});
  vi.mocked(api.listProjects).mockResolvedValue([]);
  vi.mocked(api.refreshSession).mockResolvedValue({ queued: true });
});

afterEach(() => {
  Object.defineProperty(navigator, "clipboard", { configurable: true, value: originalClipboard });
  cleanup();
  vi.clearAllMocks();
  // 「显示统计」这类开关活在模块级 view state 里，会跨用例残留。
  viewState.clear();
  localStorage.clear();
  sessionDetailCache.clear();
});

async function renderDetail(d: SessionDetail) {
  vi.mocked(api.getSessionDetail).mockResolvedValue(d);
  const navigate = vi.fn();
  const view = render(<SessionDetailView sessionId={d.session.id} navigate={navigate} />);
  await screen.findByText("会话信息");
  return { navigate, container: document.body, rerender: view.rerender, unmount: view.unmount };
}

it("browses all roots of the session workspace's current project", async () => {
  const d = detail(session("s1", { cwd: "/src/tools", project_id: "old-project" }), {
    workspace_path: { id: "first", canonical_path: "/src", project_name: "现项目", project_id: "current", exists: true },
  });
  vi.mocked(api.getProjectFileRoots).mockResolvedValue({ project: { id: "current" }, workspace_paths: [
    { id: "first", canonical_path: "/src", exists: true },
    { id: "second", canonical_path: "/library", exists: true },
  ] } as never);
  vi.mocked(api.listProjectFiles).mockResolvedValue({ entries: [], next_cursor: null });
  await renderDetail(d);
  fireEvent.click(await screen.findByRole("button", { name: "文件" }));
  expect(api.getProjectFileRoots).toHaveBeenCalledWith("current");
  expect(await screen.findByRole("button", { name: "/library" })).toBeTruthy();
  expect(screen.getByRole("button", { name: "/src" })).toBeTruthy();
});

it("prefills the current workspace project when creating a task from a session", async () => {
  const d = detail(session("s1", { project_id: "old" }), {
    workspace_path: { id: "w", canonical_path: "/src", project_id: "current", project_name: "现项目", exists: true },
  });
  vi.mocked(api.listProjectCards).mockResolvedValue([{ id: "current", name: "现项目", is_agent: true }] as never);
  vi.mocked(api.taskWrite).mockResolvedValue({ task_id: "created" });
  const { navigate } = await renderDetail(d);
  fireEvent.click(screen.getByRole("button", { name: "更多操作" }));
  fireEvent.click(screen.getByRole("menuitem", { name: "新建任务" }));
  await screen.findByRole("button", { name: "移除项目 现项目" });
  fireEvent.change(screen.getByRole("textbox", { name: "标题" }), { target: { value: "测试任务" } });
  fireEvent.click(screen.getByRole("button", { name: "创建" }));
  await waitFor(() => expect(navigate).toHaveBeenCalledWith({ view: "workstream", workstreamId: "created", initialTitle: "测试任务" }));
  expect(api.taskWrite).toHaveBeenCalledWith("task_create", {
    title: "测试任务", description: "", project_ids: ["current"],
  }, expect.any(String));
});

it("shows message statistics and access to history and mail", async () => {
  await renderDetail(detail(session("s1", { title: "测试统计会话" }), {
    message_stats: { user_messages: 5, assistant_messages: 8 },
  }));

  expect(screen.getByRole("button", { name: "写信" })).toBeTruthy();
  expect(screen.getByRole("region", { name: "对话信箱" })).toBeTruthy();
  expect(screen.getByText("会话统计")).toBeTruthy();
  expect(screen.getByText("用户消息 5")).toBeTruthy();
  expect(screen.getByText("助手回复 8")).toBeTruthy();
  expect(screen.getByRole("button", { name: "聊天" })).toBeTruthy();
});

it("shows tasks and progress independently of the collapsed permissions and hides ended tasks by default", async () => {
  const { navigate } = await renderDetail(detail(session("lead"), { managed_tasks: [
    { id: "release", title: "发版计划", status: "active", completed: 2, total: 5 },
    { id: "later", title: "等待验收", status: "paused", completed: 0, total: 0 },
    { id: "done", title: "旧版本", status: "completed", completed: 1, total: 1 },
    { id: "cancel", title: "取消上线", status: "cancelled", completed: 0, total: 1 },
  ] }));
  const tasks = within(screen.getByRole("region", { name: "负责任务" }));
  expect(api.getSessionPermissions).not.toHaveBeenCalled();
  tasks.getByText("进行中");
  tasks.getByText("已暂停");
  expect(tasks.getByRole("progressbar").getAttribute("value")).toBe("2");
  tasks.getByText("已完成 2 / 5");
  expect(tasks.queryByRole("button", { name: "旧版本" })).toBeNull();
  expect(tasks.queryByRole("button", { name: "取消上线" })).toBeNull();
  fireEvent.click(tasks.getByRole("button", { name: /已结束/ }));
  tasks.getByRole("button", { name: "旧版本" });
  tasks.getByRole("button", { name: "取消上线" });
  fireEvent.click(tasks.getByRole("button", { name: "发版计划" }));
  expect(navigate).toHaveBeenCalledWith({ view: "workstream", workstreamId: "release", initialTitle: "发版计划" });
});

it("shows assigned items in the session side panel and opens their task detail", async () => {
  vi.mocked(invoke).mockResolvedValue([{
    task_id: "task-worker", title: "跨设备验收", status: "active", role: "worker",
    items: [{ id: "item-check", title: "核对结果", status: "active", activity_status: "已接单", dispatch_id: "dispatch-check" }],
  }] as never);
  const { navigate } = await renderDetail(detail(session("worker")));
  expect(await screen.findByRole("region", { name: "当前任务与事项" })).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: "跨设备验收" }));
  fireEvent.click(screen.getByRole("button", { name: "打开事项 核对结果" }));
  expect(navigate).toHaveBeenCalledWith({ view: "workstream", workstreamId: "task-worker", initialTitle: "跨设备验收",
    itemId: "item-check", dispatchId: "dispatch-check" });
  expect(invoke).toHaveBeenCalledWith("session_task_work", { sessionId: "worker" });
});

it("reads session permissions on demand and shows their current sources and scopes", async () => {
  const agent: SessionPermissions = {
    session_id: "s1", agent_id: "agent-one", project_id: "agent-project", project_name: "Ned", history_scope: "project",
    plugin_enabled: true, task_scope: "workspace", mailbox_scope: "self", can_lead: true, can_dispatch: true,
    supports_instruction: true, supports_auto_assign: false, supports_mail_wake: true, supports_auto_start: true,
    supports_auto_resume: false,
  };
  vi.mocked(api.getSessionPermissions).mockRejectedValueOnce(new Error("权限投影暂不可用")).mockResolvedValue(agent);
  const { navigate } = await renderDetail(detail(session("s1")));
  expect(api.getSessionPermissions).not.toHaveBeenCalled();
  fireEvent.click(screen.getByRole("button", { name: "会话权限" }));
  const permissions = within(screen.getByRole("region", { name: "会话权限" }));
  expect((await permissions.findByRole("alert")).textContent).toContain("权限投影暂不可用");
  fireEvent.click(permissions.getByRole("button", { name: "重试读取" }));
  fireEvent.click(await permissions.findByRole("button", { name: "Ned" }));
  expect(navigate).toHaveBeenCalledWith({ view: "project", projectId: "agent-project", fromAgents: true });
  permissions.getByRole("button", { name: "复制智能体 ID" });
  expect(permissions.queryByText("agent-one")).toBeNull();
  permissions.getByText("历史消息");
  permissions.getByText("工作区全部任务");
  permissions.getByText("仅接受指定");
  for (const label of ["信箱", "任务管理", "指定派工", "自动派工", "派工"]) {
    expect(permissions.queryByText(label)).toBeNull();
  }
  const refresh = () => fireEvent.click(permissions.getByRole("button", { name: "刷新会话权限" }));
  vi.mocked(api.getSessionPermissions).mockResolvedValue({
    ...agent, agent_id: null, project_id: "p", project_name: "普通项目", history_scope: "project",
    task_scope: "workspace", supports_auto_assign: true, supports_auto_resume: true,
  });
  refresh();
  await permissions.findByText("指定或项目自动分配");
  permissions.getByText("工作区全部任务");
  expect(permissions.queryByText("身份")).toBeNull();
  expect(screen.queryByRole("region", { name: "负责任务" })).toBeNull();
  permissions.getByText("来信唤醒、续接、新建会话");
  fireEvent.click(permissions.getByRole("button", { name: "普通项目" }));
  expect(navigate).toHaveBeenCalledWith({ view: "project", projectId: "p" });

  vi.mocked(api.getSessionPermissions).mockResolvedValue({
    ...agent, agent_id: null, project_id: null, project_name: null, history_scope: "self",
    task_scope: "workspace", can_dispatch: true, supports_instruction: false, supports_auto_start: false,
  });
  refresh();
  await permissions.findByText("来信唤醒");
  permissions.getByText("仅本会话");
  permissions.getByText("工作区全部任务");
  for (const label of ["派工", "接单方式", "智能体"]) {
    expect(permissions.queryByText(label)).toBeNull();
  }

  vi.mocked(api.getSessionPermissions).mockResolvedValue({
    ...agent, agent_id: null, project_id: "noending-system", project_name: null, history_scope: "self",
    task_scope: "none", can_lead: false, can_dispatch: false,
    supports_instruction: false, supports_mail_wake: false, supports_auto_start: false,
  });
  refresh();
  await waitFor(() => expect(permissions.queryByText("自动操作")).toBeNull());
  permissions.getByText("仅本会话");
  expect(permissions.queryByText("任务查阅")).toBeNull();

  vi.mocked(api.getSessionPermissions).mockResolvedValue({ ...agent, plugin_enabled: false });
  refresh();
  await permissions.findByText("NoEnding 插件已停用");
  expect(permissions.queryByText("历史消息")).toBeNull();
  expect(permissions.queryByText("工作区全部任务")).toBeNull();
});

// 执行信息

it("reveals the source by clicking the path itself", async () => {
  await renderDetail(detail(session("me")));

  screen.getByText("源会话");
  expect(screen.queryByText("源会话已不存在")).toBeNull();
  expect(screen.queryByText("无法确认源会话状态")).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "标识与统计" }));
  fireEvent.click(screen.getByRole("button", { name: "/tmp/rollout.jsonl" }));
  await waitFor(() => expect(api.revealSessionSource).toHaveBeenCalledWith("me"));
});

it("renders separate terminal and desktop actions for codex session even if source is missing", async () => {
  await renderDetail(detail(session("me"), { source_status: "missing", can_resume: false }));

  screen.getByText("源会话已不存在");
  // Codex supports both entries, with desktop actions in the menu.
  fireEvent.click(screen.getByRole("button", { name: "更多操作" }));
  fireEvent.click(screen.getByRole("button", { name: "标识与统计" }));
  const resume = screen.getByRole("menuitem", { name: "在桌面应用中继续" }) as HTMLButtonElement;
  expect(resume.disabled).toBe(false);
  screen.getByRole("menuitem", { name: "在外部终端中继续" });

  expect(screen.getByRole("button", { name: "在终端中继续" })).toBeTruthy();

  // 源不在，路径退回纯文本：没有可点的定位入口，只有警告。
  expect(screen.queryByRole("button", { name: "/tmp/rollout.jsonl" })).toBeNull();
});

it("shows only terminal continue button for terminal-only formats and desktop for desktop-only", async () => {
  // Claude Code: terminal only
  const { unmount } = await renderDetail(detail(session("claude-1", { agent: "claude_code" })));
  expect(screen.getByRole("button", { name: "在终端中继续" })).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: "更多操作" }));
  expect(screen.queryByRole("menuitem", { name: "在桌面应用中继续" })).toBeNull();
  vi.mocked(api.launchExternalResume).mockResolvedValue({ launched_via: "系统终端", command_line: "", note: "" });
  fireEvent.click(screen.getByRole("menuitem", { name: "在外部终端中继续" }));
  expect(api.launchExternalResume).toHaveBeenCalledWith("claude-1");
  expect(api.launchEmbeddedResume).not.toHaveBeenCalled();
  unmount();

  // Antigravity Desktop: desktop only
  await renderDetail(detail(session("ag-1", { agent: "antigravity", source_kind: "antigravity_desktop" })));
  fireEvent.click(screen.getByRole("button", { name: "更多操作" }));
  expect(screen.getByRole("menuitem", { name: "在桌面应用中继续" })).toBeTruthy();
  expect(screen.queryByRole("menuitem", { name: "在外部终端中继续" })).toBeNull();
  expect(screen.queryByRole("button", { name: "在终端中继续" })).toBeNull();
});

// Fork

it("handles fork origin provenance: linked session, missing source, and non-fork", async () => {
  // 1. Linked source session
  const meWithFork = session("me", { forked_from_session_id: "orig" });
  const { navigate, unmount } = await renderDetail(detail(meWithFork, {
    forked_from: session("orig", { title: "原始会话" }),
  }));
  fireEvent.click(screen.getByRole("button", { name: "标识与统计" }));
  fireEvent.click(screen.getByRole("button", { name: "分叉自：原始会话" }));
  expect(navigate).toHaveBeenCalledWith({ view: "session", sessionId: "orig", initialTitle: "原始会话", initialTool: "codex" });
  unmount();

  // 2. Missing source session
  const meWithMissingFork = session("me", { forked_from_session_id: "ghost" });
  const { unmount: unmountMissing } = await renderDetail(detail(meWithMissingFork));
  screen.getByText(/来源会话不在 NoEnding 库里/);
  screen.getByText(/ghost/);
  unmountMissing();

  // 3. Not a fork
  await renderDetail(detail(session("me")));
  expect(screen.queryByText(/分叉自/)).toBeNull();
});

// 已归档横幅

function preview(over: Partial<LocalDeletePreview> = {}): LocalDeletePreview {
  return {
    session_id: "me",
    session_title: "会话一",
    agent: "codex",
    root_native_session_id: "me-agent",
    root_source_status: "missing",
    message_count: 3,

    ...over,
  };
}

function archivedDetail(over: Partial<SessionDetail> = {}): SessionDetail {
  return detail(session("me", { archived_at: "2026-09-24T00:00:00+00:00" }), {
    can_resume: false,
    ...over,
  });
}

// 点删除之后：先查源状态，告知这次是彻底删除还是会被重新入库，用户再确认。

it("checks root source status in local delete preview", async () => {
  // 1. Root source present
  vi.mocked(api.getSessionLocalDeletePreview).mockResolvedValue(
    preview({ root_source_status: "present" }),
  );
  const { unmount } = await renderDetail(archivedDetail({ source_status: "present" }));
  expect(screen.queryByText("该会话已归档")).toBeNull();
  expect(screen.getByText("归档时间")).toBeDefined();
  fireEvent.click(screen.getByRole("button", { name: "更多操作" }));
  screen.getByRole("menuitem", { name: "取消归档" });
  fireEvent.click(screen.getByRole("menuitem", { name: "永久删除" }));
  await screen.findByText(/Root 源会话仍然存在/);
  screen.getByText(/下一次同步会从它重新同步/);
  screen.getByText("3 条会话消息");
  screen.getByRole("button", { name: "删除" });
  unmount();

  // 2. Root source missing
  vi.mocked(api.getSessionLocalDeletePreview).mockResolvedValue(
    preview({ root_source_status: "missing" }),
  );
  await renderDetail(archivedDetail({ source_status: "missing" }));
  fireEvent.click(screen.getByRole("button", { name: "更多操作" }));
  fireEvent.click(screen.getByRole("menuitem", { name: "永久删除" }));
  await screen.findByText(/本地数据删除后无法找回/);
  expect(screen.queryByText(/Root 源会话仍然存在/)).toBeNull();
});

it("triggers incremental scan when clicking the refresh button in header", async () => {
  await renderDetail(detail(session("me")));

  fireEvent.click(screen.getByRole("button", { name: "更多操作" }));
  const refreshBtn = screen.getByRole("menuitem", { name: "增量同步" });
  expect(refreshBtn).toBeTruthy();
  fireEvent.click(refreshBtn);
  await waitFor(() => expect(api.refreshSession).toHaveBeenCalledWith("me"));
});

it("keeps cached session details visible while refreshing on remount", async () => {
  await renderDetail(detail(session("me", { title: "已缓存的会话" })));
  cleanup();

  const refresh = deferred<SessionDetail>();
  vi.mocked(api.getSessionDetail).mockReturnValueOnce(refresh.promise);
  render(<SessionDetailView sessionId="me" navigate={vi.fn()} />);
  expect(screen.getByText("已缓存的会话")).toBeTruthy();
  await act(async () => refresh.resolve(detail(session("me", { title: "刷新的会话" }))));
  expect(screen.getByText("刷新的会话")).toBeTruthy();
});

it("copies a labeled NoEnding session ID and preserves the raw AgentTool ID", async () => {
  const writeText = vi.fn().mockResolvedValue(undefined);
  Object.defineProperty(navigator, "clipboard", { configurable: true, value: { writeText } });

  const me = session("session-123", {
    root_native_session_id: "agent-root-456",
    source_path: "/path/to/source.jsonl",
  });
  await renderDetail(detail(me));

  // Copy icon button for "会话 ID"
  fireEvent.click(screen.getByRole("button", { name: "标识与统计" }));
  const copySessionIdBtn = screen.getByRole("button", { name: "复制会话 ID" });
  expect(copySessionIdBtn).toBeDefined();
  fireEvent.click(copySessionIdBtn);
  await waitFor(() => expect(writeText).toHaveBeenCalledWith("NoEnding ID：session-123"));

  // Copy icon button for "运行工具会话 ID"
  const copyAgentIdBtn = screen.getByRole("button", { name: "复制 运行工具会话 ID" });
  expect(copyAgentIdBtn).toBeDefined();
  fireEvent.click(copyAgentIdBtn);
  await waitFor(() => expect(writeText).toHaveBeenCalledWith("agent-root-456"));

  // Copy icon button for "源会话"
  const copySourceBtn = screen.getByRole("button", { name: "复制源会话路径" });
  expect(copySourceBtn).toBeDefined();
  fireEvent.click(copySourceBtn);
  await waitFor(() => expect(writeText).toHaveBeenCalledWith("/path/to/source.jsonl"));
  // 会话统计不再提供复制按钮
  expect(screen.queryByRole("button", { name: "复制会话统计" })).toBeNull();
});

it("allows archived sessions to sync while blocking continue", async () => {
  await renderDetail(archivedDetail());
  fireEvent.click(screen.getByRole("button", { name: "更多操作" }));
  screen.getByRole("menuitem", { name: "增量同步" });
  expect(screen.getByRole("menuitem", { name: "在桌面应用中继续" })).toHaveProperty("disabled", true);
  expect(screen.getByRole("menuitem", { name: "在外部终端中继续" })).toHaveProperty("disabled", true);
  expect(screen.queryByRole("menuitem", { name: "新建任务" })).toBeNull();
  const terminal = screen.getByRole("button", { name: "在终端中继续" });
  expect((terminal as HTMLButtonElement).disabled).toBe(true);
  fireEvent.click(terminal);
  expect(api.launchEmbeddedResume).not.toHaveBeenCalled();
  expect(api.continueSessionDesktop).not.toHaveBeenCalled();
});

it("keeps the known session title throughout a delayed detail load", async () => {
  let resolve!: (value: SessionDetail) => void;
  vi.mocked(api.getSessionDetail).mockReturnValueOnce(new Promise(done => { resolve = done; }));
  const navigate = vi.fn();
  render(<SessionDetailView sessionId="s1" initialTitle="稳定标题" initialTool="codex" navigate={navigate} />);
  expect(screen.getByRole("heading", { level: 1 }).textContent).toBe("稳定标题");
  fireEvent.click(screen.getByRole("button", { name: "历史消息" }));
  expect(navigate).toHaveBeenLastCalledWith(expect.objectContaining({ initialTitle: "稳定标题", initialTool: "codex" }));
  await act(async () => resolve(detail(session("s1", { title: "稳定标题" }))));
  expect(screen.getByRole("heading", { level: 1 }).textContent).toBe("稳定标题");
});

it("blocks continue when working directory does not exist", async () => {
  vi.mocked(api.getSessionTerminalStates).mockResolvedValue({ "missing-dir": { available: false, reason: "工作目录不存在，无法继续会话" } });
  const missingDirSession = session("missing-dir", { cwd: "/deleted/path" });
  const d = detail(missingDirSession, {
    can_resume: false,
    workspace_path: {
      id: "wp1",
      canonical_path: "/deleted/path",
      exists: false,
      project_id: "p1",
      project_name: "Deleted Project",
    },
  });
  await renderDetail(d);

  fireEvent.click(screen.getByRole("button", { name: "更多操作" }));
  const desktopBtn = screen.getByRole("menuitem", { name: "在桌面应用中继续" }) as HTMLButtonElement;
  expect(desktopBtn.disabled).toBe(true);
  expect(screen.getByRole("menuitem", { name: "在外部终端中继续" })).toHaveProperty("disabled", true);
  expect(desktopBtn.title).toBe("工作目录不存在，无法继续会话");

  const terminalBtn = screen.getByRole("button", { name: "在终端中继续" }) as HTMLButtonElement;
  expect(terminalBtn.disabled).toBe(true);
  expect(terminalBtn.title).toBe("工作目录不存在，无法继续会话");

  fireEvent.click(terminalBtn);
  expect(api.launchEmbeddedResume).not.toHaveBeenCalled();
  expect(api.continueSessionDesktop).not.toHaveBeenCalled();
});

it("shows the physical compressed source and uses it for copy and reveal", async () => {
  const path = "/path/to/rollout.jsonl.zst";
  const writeText = vi.fn().mockResolvedValue(undefined);
  Object.defineProperty(navigator, "clipboard", { configurable: true, value: { writeText } });
  await renderDetail(detail(session("compressed", { agent: "codex", source_path: path })));
  expect(screen.getByText("Zstd 压缩")).toBeDefined();
  fireEvent.click(screen.getByRole("button", { name: "标识与统计" }));
  fireEvent.click(screen.getByRole("button", { name: path }));
  await waitFor(() => expect(api.revealSessionSource).toHaveBeenCalledWith("compressed"));
  fireEvent.click(screen.getByRole("button", { name: "复制源会话路径" }));
  await waitFor(() => expect(writeText).toHaveBeenCalledWith(path));
});
