import { deferred } from "../../test/deferred";
import { detail, session } from "./sessionFixtures";
import { clearReadResources } from "../../hooks/readResource";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import SessionDetailView, { sessionDetailCache, sessionContextCache } from "./SessionDetailView";
import { api } from "../../api";
import { viewState } from "../../hooks/useViewState";
import type {
  SessionContextView,
  LocalDeletePreview,
  SessionDetail,
  SessionPermissions,
} from "../../types";

// 只覆盖重构后的详情页：源会话状态、fork 链接、
// 已归档横幅的删除入口、「所属任务」单 Owner 入口，以及 Context 面板。
vi.mock("../../api", () => ({
  api: {
    latestSummaryDelegation: vi.fn(),
    getOperationStatus: vi.fn().mockResolvedValue([]),
    listSessionSchedules: vi.fn().mockResolvedValue([]),
    mailboxList: vi.fn().mockResolvedValue({items:[],total:0,unread:0,next_cursor:null}),
    getSessionTerminalStates: vi.fn(async (ids: string[]) => Object.fromEntries(ids.map(id => [id, { available: true, reason: null }]))),
    terminalList: vi.fn().mockResolvedValue([]),
    getToolStatus: vi.fn().mockResolvedValue({}),
    launchEmbeddedResume: vi.fn(),
    continueSessionDesktop: vi.fn(),
    getSessionDetail: vi.fn(),
    getSessionPermissions: vi.fn(),
    getProjectFileRoots: vi.fn(),
    listProjectFiles: vi.fn(),
    revealSessionSource: vi.fn(),
    revealSessionMemberSource: vi.fn(),
    getSessionContext: vi.fn().mockResolvedValue({
      session_id: "",
      fields: null,
      revision: 0,
      ingest_generation: 0,
      processed_through_seq: 0,
      latest_message_seq: 0, freshness: { refreshed_at: null, pending_messages: 0, history_rewritten_sessions: 0, unknown_coverage_sessions: 0, pending: false },
      updated_at: null,
      pending: false,
    }),
    listProjectCards: vi.fn(),
    listSessions: vi.fn(),
    sendSummaryDelegation: vi.fn(),
    listProjects: vi.fn().mockResolvedValue([]),
    archiveSession: vi.fn(),
    restoreSession: vi.fn(),
    getSessionLocalDeletePreview: vi.fn(),
    permanentlyDeleteSession: vi.fn(),
    refreshSession: vi.fn().mockResolvedValue({ queued: true }),
  },
}));

const originalClipboard = navigator.clipboard;
beforeEach(() => {
  clearReadResources();
  vi.resetAllMocks();
  vi.mocked(api.latestSummaryDelegation).mockResolvedValue(null);
  vi.mocked(api.getOperationStatus).mockResolvedValue([]);
  vi.mocked(api.getSessionTerminalStates).mockImplementation(async ids => Object.fromEntries(ids.map(id => [id, { available: true, reason: null }])));
  vi.mocked(api.terminalList).mockResolvedValue([]);
  vi.mocked(api.mailboxList).mockResolvedValue({items:[],total:0,unread:0,next_cursor:null});
  vi.mocked(api.getToolStatus).mockResolvedValue({});
  vi.mocked(api.getSessionContext).mockResolvedValue({ session_id: "", fields: null, revision: 0, ingest_generation: 0, processed_through_seq: 0, latest_message_seq: 0, freshness: { refreshed_at: null, pending_messages: 0, history_rewritten_sessions: 0, unknown_coverage_sessions: 0, pending: false }, updated_at: null, pending: false });
  vi.mocked(api.listProjectCards).mockResolvedValue([{
    id: "project", name: "研发", is_agent: true, kind: "git", visibility: "normal", name_customized: false, path_count: 1,
    missing_path_count: 0, session_count: 2, workstream_count: 0, representative_paths: [], search_paths: [],
    updated_at: "", last_activity_at: null,
  }]);
  vi.mocked(api.listSessions).mockResolvedValue([
    session("worker-a-session", { title: "整理记录" }), session("worker-b-session", { title: "整理记录" }),
  ]);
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
  sessionContextCache.clear();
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

it("shows message statistics and access to history and mail", async () => {
  await renderDetail(detail(session("s1", { title: "测试统计会话" }), {
    ingested_message_sequence: 13,
    message_stats: { user_messages: 5, assistant_messages: 8 },
  }));

  expect(screen.getByRole("button", { name: "写信" })).toBeTruthy();
  expect(screen.getByText("会话统计")).toBeTruthy();
  expect(screen.getByText("用户消息 5")).toBeTruthy();
  expect(screen.getByText("助手回复 8")).toBeTruthy();
  expect(screen.getByRole("button", { name: "历史消息" })).toBeTruthy();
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

it("reads session permissions on demand and shows their current sources and scopes", async () => {
  const agent: SessionPermissions = {
    session_id: "s1", agent_id: "agent-one", project_id: "agent-project", project_name: "Ned", history_scope: "ordinary_projects",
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
  await permissions.findByText("Ned");
  permissions.getByRole("button", { name: "复制智能体 ID" });
  expect(permissions.queryByText("agent-one")).toBeNull();
  permissions.getByText("全部共享任务");
  permissions.getByText("仅接受指定");
  for (const label of ["信箱", "任务管理", "指定派工", "自动派工", "派工"]) {
    expect(permissions.queryByText(label)).toBeNull();
  }
  const refresh = () => fireEvent.click(permissions.getByRole("button", { name: "刷新会话权限" }));
  vi.mocked(api.getSessionPermissions).mockResolvedValue({
    ...agent, agent_id: null, project_id: "p", project_name: "普通项目", history_scope: "project",
    task_scope: "project", supports_auto_assign: true, supports_auto_resume: true,
  });
  refresh();
  await permissions.findByText("本项目关联任务");
  permissions.getByText("指定或项目自动分配");
  expect(permissions.queryByText("身份")).toBeNull();
  expect(screen.queryByRole("region", { name: "负责任务" })).toBeNull();
  permissions.getByText("来信唤醒、续接、新建会话");
  fireEvent.click(permissions.getByRole("button", { name: "普通项目" }));
  expect(navigate).toHaveBeenCalledWith({ view: "project", projectId: "p" });

  vi.mocked(api.getSessionPermissions).mockResolvedValue({
    ...agent, agent_id: null, project_id: null, project_name: null, history_scope: "self",
    task_scope: "self", can_dispatch: false, supports_instruction: false, supports_auto_start: false,
  });
  refresh();
  await permissions.findByText("来信唤醒");
  permissions.getByText("仅本会话");
  for (const label of ["任务查阅", "派工", "接单方式", "智能体"]) {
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
  expect(permissions.queryByText("原文与摘要")).toBeNull();
  expect(permissions.queryByText("全部共享任务")).toBeNull();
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
  unmount();

  // Antigravity Desktop: desktop only
  await renderDetail(detail(session("ag-1", { agent: "antigravity", source_kind: "antigravity_desktop" })));
  fireEvent.click(screen.getByRole("button", { name: "更多操作" }));
  expect(screen.getByRole("menuitem", { name: "在桌面应用中继续" })).toBeTruthy();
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
    session_context_count: 0,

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
  screen.getByText("0 条 Context 摘要记录");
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

// Context 面板

function contextView(over: Partial<SessionContextView> = {}): SessionContextView {
  return {
    session_id: "me",
    fields: null,
    revision: 0,
    ingest_generation: 0,
    processed_through_seq: 0,
    latest_message_seq: 0, freshness: { refreshed_at: null, pending_messages: 0, history_rewritten_sessions: 0, unknown_coverage_sessions: 0, pending: false },
    updated_at: null,
    pending: false,
    ...over,
  };
}

async function selectRecipient() {
  const send = screen.getByRole("button", { name: "发送提取请求" });
  expect(send).toHaveProperty("disabled", true);
  fireEvent.click(await screen.findByRole("button", { name: "提取方：选择本会话或智能体" }));
  fireEvent.click(screen.getByRole("option", { name: "研发" }));
  fireEvent.click(await screen.findByRole("button", { name: "收件会话：选择会话" }));
  fireEvent.click(screen.getByRole("option", { name: "整理记录 · worker-b" }));
  expect(send).toHaveProperty("disabled", false);
  return send;
}

it("can send the summary request to this session without a project or another recipient", async () => {
  vi.mocked(api.getSessionContext).mockResolvedValue(contextView({ pending: true }));
  await renderDetail(detail(session("me"), { ingested_message_sequence: 1 }));
  fireEvent.click(await screen.findByRole("button", { name: "更新摘要" }));
  fireEvent.click(await screen.findByRole("button", { name: "提取方：选择本会话或智能体" }));
  expect(screen.queryByRole("option", { name: "研发" })).toBeNull();
  fireEvent.click(screen.getByRole("option", { name: "本会话" }));
  expect(screen.queryByText("收件会话")).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "发送提取请求" }));
  await waitFor(() => expect(api.sendSummaryDelegation).toHaveBeenCalledWith("me","update","me",expect.any(String)));
});

it("copies the summary and refreshes the pending increment from a saved delegation despite a late read", async () => {
  vi.mocked(api.getSessionContext).mockResolvedValue(contextView({
    fields: {
      summary: { items: [{ id: "SessionDetailView.test-item-1", title: "前端入口重构", description: "**正在重构前端入口**，删掉 Context Intelligence 开关。", details: ["下一步补测试。"] }] },
    },
    pending: true,
    revision: 3,
  }));
  await renderDetail(detail(session("me", { project_id: "project" }), {
    ingested_message_sequence: 1,
  }));

  screen.getByText("会话摘要（1）");
  expect(screen.getByText("正在重构前端入口").tagName).toBe("STRONG");
  const writeText = vi.fn().mockResolvedValue(undefined);
  Object.defineProperty(navigator, "clipboard", { configurable: true, value: { writeText } });
  fireEvent.click(screen.getByRole("button", { name: "复制摘要" }));
  await waitFor(() => expect(writeText).toHaveBeenCalledWith(
    "### 前端入口重构\n\n**正在重构前端入口**，删掉 Context Intelligence 开关。\n\n- 下一步补测试。",
  ));
  screen.getByText(/删掉 Context Intelligence 开关/);
  screen.getByText(/补测试/);
  fireEvent.click(screen.getByRole("button", { name: "更新摘要" }));
  screen.getByRole("dialog", { name: "增量更新会话摘要" });
  const send = await selectRecipient();
  const stale = deferred<SessionContextView>();
  vi.mocked(api.getSessionContext).mockReturnValueOnce(stale.promise).mockResolvedValue(contextView({
    fields: { summary: { items: [{ id: "new", title: "合并后的摘要", description: "", details: [] }] } },
    revision: 4,
  }));
  vi.mocked(api.latestSummaryDelegation).mockResolvedValue({
    message_id: "letter", recipient: "worker-b-session", title: "整理记录", state: "saved", error: null,
  });
  fireEvent.click(send);
  await screen.findByText("合并后的摘要");
  expect(api.sendSummaryDelegation).toHaveBeenCalledWith("me", "update", "worker-b-session", expect.any(String));
  screen.getByText(/摘要已保存/);
  await act(async () => stale.resolve(contextView({ pending: true })));
  expect(screen.queryByRole("button", { name: "更新摘要" })).toBeNull();
  screen.getByText("合并后的摘要");
});

it("allows regenerating a current summary without pending messages", async () => {
  vi.mocked(api.getSessionContext).mockResolvedValue(contextView({
    fields: {
      summary: { items: [{ id: "SessionDetailView.test-item-2", title: "已完成", description: "", details: [] }] },
    },
    pending: false,
    revision: 1,
  }));
  await renderDetail(detail(session("me", { project_id: "project" }), {
    ingested_message_sequence: 1,
  }));

  expect(screen.queryByRole("button", { name: "更新摘要" })).toBeNull();
  const sent = deferred<void>();
  vi.mocked(api.sendSummaryDelegation).mockRejectedValueOnce("暂时无法投递").mockReturnValueOnce(sent.promise);
  fireEvent.click(screen.getByRole("button", { name: "重新生成" }));
  screen.getByRole("dialog", { name: "重新生成会话摘要" });
  const send = await selectRecipient();
  fireEvent.click(send);
  await screen.findByText("暂时无法投递");
  const requestId = vi.mocked(api.sendSummaryDelegation).mock.calls[0][3];
  fireEvent.click(send);
  expect(send).toHaveProperty("disabled", true);
  fireEvent.keyDown(document, { key: "Escape" });
  expect(screen.getByRole("dialog")).toBeTruthy();
  expect(api.sendSummaryDelegation).toHaveBeenLastCalledWith("me", "regenerate", "worker-b-session", requestId);
  await act(async () => sent.resolve());
  expect(screen.queryByRole("dialog")).toBeNull();
});

it("retries a summary read without sending a request and retires an obsolete update dialog", async () => {
  vi.mocked(api.getSessionContext).mockRejectedValueOnce("读取失败").mockResolvedValue(contextView({ pending: true }));
  await renderDetail(detail(session("me", { project_id: "project" }), { ingested_message_sequence: 1 }));
  fireEvent.click(await screen.findByRole("button", { name: "重试读取摘要" }));
  fireEvent.click(await screen.findByRole("button", { name: "更新摘要" }));
  const send = await selectRecipient();
  vi.mocked(api.getSessionContext).mockResolvedValueOnce(contextView({ pending: true })).mockResolvedValue(contextView());
  vi.mocked(api.latestSummaryDelegation).mockResolvedValue({
    message_id: "prior", recipient: "worker-a-session", title: "整理记录", state: "skipped", error: null,
  });
  await act(async () => { window.dispatchEvent(new Event("noending:sync")); });
  screen.getByText(/没有可提取的内容/);
  expect(send).toHaveProperty("disabled", true);
  fireEvent.click(send);
  expect(api.sendSummaryDelegation).not.toHaveBeenCalled();
});

it("triggers incremental scan when clicking the refresh button in header", async () => {
  await renderDetail(detail(session("me")));

  fireEvent.click(screen.getByRole("button", { name: "更多操作" }));
  const refreshBtn = screen.getByRole("menuitem", { name: "增量同步" });
  expect(refreshBtn).toBeTruthy();
  fireEvent.click(refreshBtn);
  await waitFor(() => expect(api.refreshSession).toHaveBeenCalledWith("me"));
});

it("restores cached session details and summary together while refreshing on remount", async () => {
  const data = detail(session("me", { title: "已缓存的会话" }));
  const context = contextView({
    fields: {
      summary: { items: [{ id: "cached-summary", title: "已缓存的会话摘要", description: "", details: [] }] },
    },
  });
  vi.mocked(api.getSessionContext).mockResolvedValue(context);
  await renderDetail(data);
  await screen.findByText("已缓存的会话摘要");
  cleanup();

  let resolveDetail!: (value: typeof data) => void;
  let resolveContext!: (value: typeof context) => void;
  vi.mocked(api.getSessionDetail).mockReturnValue(new Promise(resolve => { resolveDetail = resolve; }));
  vi.mocked(api.getSessionContext).mockReturnValue(new Promise(resolve => { resolveContext = resolve; }));
  render(<SessionDetailView sessionId="me" navigate={vi.fn()} />);

  expect(screen.getByText("已缓存的会话")).toBeTruthy();
  expect(screen.getByText("已缓存的会话摘要")).toBeTruthy();
  expect(screen.getByRole("button", { name: "复制摘要" })).toBeTruthy();
  await act(async () => { resolveDetail(data); resolveContext(context); });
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
  // 会话统计不再提供复制按钮
  expect(screen.queryByRole("button", { name: "复制会话统计" })).toBeNull();
});

it("allows archived sessions to sync and generate summaries while blocking continue", async () => {
  vi.mocked(api.getSessionContext).mockResolvedValue(contextView({ pending: true }));
  await renderDetail(archivedDetail({ ingested_message_sequence: 1, session: session("me", {project_id:"project", archived_at:"2026-09-24"}) }));
  fireEvent.click(screen.getByRole("button", { name: "更多操作" }));
  screen.getByRole("menuitem", { name: "增量同步" });
  fireEvent.keyDown(screen.getByRole("menu"), { key: "Escape" });
  fireEvent.click(screen.getByRole("button", { name: "更新摘要" }));
  fireEvent.click(await selectRecipient());
  await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  expect(api.sendSummaryDelegation).toHaveBeenCalledWith("me", "update", "worker-b-session", expect.any(String));
  fireEvent.click(screen.getByRole("button", { name: "更多操作" }));
  expect((screen.getByRole("menuitem", { name: "在桌面应用中继续" }) as HTMLButtonElement).disabled).toBe(true);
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
