import { clearReadResources } from "../../hooks/readResource";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import SessionDetailView, { sessionDetailCache, sessionContextCache } from "./SessionDetailView";
import { api } from "../../api";
import { viewState } from "../../hooks/useViewState";
import type {
  Session,
  SessionContextView,
  LocalDeletePreview,
  SessionDetail,
  SessionMessage,
  SessionWindowMessage,

} from "../../types";

// 只覆盖重构后的详情页：源会话状态、fork 链接、
// 已归档横幅的删除入口、「所属任务」单 Owner 入口，以及 Context 面板。
vi.mock("../../api", () => ({
  api: {
    getExtractionSettings: vi.fn(),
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
      latest_message_seq: 0, freshness: { refreshed_at: null, pending_messages: 0, history_rewritten_sessions: 0, unknown_coverage_sessions: 0, summary_changed_sessions: 0, scope_changed: false, pending: false },
      updated_at: null,
      pending: false,
    }),
    regenerateSessionContext: vi.fn().mockResolvedValue({ session_id: "", status: "updated", revision: 1 }),
    updateSessionContext: vi.fn().mockResolvedValue({
      session_id: "",
      status: "updated",
      revision: 1,
    }),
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
  vi.mocked(api.getExtractionSettings).mockResolvedValue({ tool: "codex", runtime: { model: null, effort: null, provider: null } });
  vi.mocked(api.getOperationStatus).mockResolvedValue([]);
  vi.mocked(api.getSessionTerminalStates).mockImplementation(async ids => Object.fromEntries(ids.map(id => [id, { available: true, reason: null }])));
  vi.mocked(api.terminalList).mockResolvedValue([]);
  vi.mocked(api.mailboxList).mockResolvedValue({items:[],total:0,unread:0,next_cursor:null});
  vi.mocked(api.getToolStatus).mockResolvedValue({});
  vi.mocked(api.getSessionContext).mockResolvedValue({ session_id: "", fields: null, revision: 0, ingest_generation: 0, processed_through_seq: 0, latest_message_seq: 0, freshness: { refreshed_at: null, pending_messages: 0, history_rewritten_sessions: 0, unknown_coverage_sessions: 0, summary_changed_sessions: 0, scope_changed: false, pending: false }, updated_at: null, pending: false });
  vi.mocked(api.updateSessionContext).mockResolvedValue({ session_id: "", status: "updated", revision: 1 });
  vi.mocked(api.regenerateSessionContext).mockResolvedValue({ session_id: "", status: "updated", revision: 2 });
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

function session(id: string, over: Partial<Session> = {}): Session {
  return {
    id,
    agent: "codex",
    root_native_session_id: `${id}-agent`,
    title: null,
    cwd: null,
    project_id: null,
    workspace_path_id: null,
    forked_from_session_id: null,
    started_at: null,
    last_activity_at: null,
    last_conversation_at: null,
    archived_at: null,
        source_kind: "codex_rollout",
        source_path: "/tmp/rollout.jsonl",
        metadata: {},
        source_file_identity: "identity",
        source_generation: 1,
        source_byte_offset: 100,
        source_last_seen_size: 100,
        source_mtime: null,
        source_prefix_hash: "",
        source_tail_hash: "",
        fact_generation: 1,
        latest_message_seq: 2,

    ...over,
  };
}


function message(
  sessionId: string,
  sequence: number,
  role: SessionMessage["role"],
  content: string,
): SessionWindowMessage {
  return {
    ordinal: sequence,
    id: `m${sequence}`,
    session_id: sessionId,
    sequence,
    role,
    content,
    ts: null,
    turn_final: true,
    source_identity_hash: "",
  };
}

function detail(me: Session, over: Partial<SessionDetail> = {}): SessionDetail {
  return {
    session: me,
    messages: [],
    workspace_path: null,
    ingested_message_sequence: 0,
    processed_message_sequence: 0,
    source_status: "present",
    can_resume: true,
    forked_from: null,
    ...over,
  };
}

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



it("renders session message stats in the sidebar", async () => {
  await renderDetail(detail(session("s1", { title: "测试统计会话" }), {
    message_stats: { user_messages: 5, assistant_messages: 8 },
  }));

  expect(screen.getByText("会话统计")).toBeTruthy();
  expect(screen.getByText("用户消息 5")).toBeTruthy();
  expect(screen.getByText("助手回复 8")).toBeTruthy();
});

it("reads session permissions on demand and shows their current sources and scopes", async () => {
  vi.mocked(api.getSessionPermissions).mockRejectedValueOnce(new Error("权限投影暂不可用")).mockResolvedValue({
    session_id: "s1", agent_id: "agent-one", project_id: "agent-project", project_name: "Ned", history_scope: "ordinary_projects", task_execution: true,
    positions: [{ id: "project-lead", kind: "project_lead", name: "发布项目", target_id: "release" }],
  });
  const { navigate } = await renderDetail(detail(session("s1")));
  expect(api.getSessionPermissions).not.toHaveBeenCalled();
  fireEvent.click(screen.getByRole("button", { name: "会话权限" }));
  const permissions = within(screen.getByRole("region", { name: "会话权限" }));
  expect((await permissions.findByRole("alert")).textContent).toContain("权限投影暂不可用");
  fireEvent.click(permissions.getByRole("button", { name: "重试读取" }));
  expect(await permissions.findByText(/Ned/)).toBeTruthy();
  expect(permissions.getByRole("button", { name: "复制智能体 ID" })).toBeTruthy();
  expect(permissions.queryByText("agent-one")).toBeNull();
  expect(permissions.getByText("本人档案和全部普通项目")).toBeTruthy();
  expect(permissions.getByText("项目负责人")).toBeTruthy();
  expect(permissions.getByText("仅关联「发布项目」的任务（可归档和恢复）")).toBeTruthy();
  expect(permissions.queryByText("团队管理")).toBeNull();
  expect(permissions.getByText("任务负责人（任务仅关联「发布项目」），须用户授权")).toBeTruthy();
  fireEvent.click(permissions.getByRole("button", { name: "发布项目" }));
  expect(navigate).toHaveBeenLastCalledWith({ view: "project", projectId: "release", initialTitle: "发布项目" });

  vi.mocked(api.getSessionPermissions).mockResolvedValue({
    session_id: "s1", agent_id: "agent-one", project_id: "agent-project", project_name: "Ned", history_scope: "ordinary_projects", task_execution: true,
    positions: [{ id: "chief", kind: "chief", name: "总负责人", target_id: null }],
  });
  fireEvent.click(permissions.getByRole("button", { name: "刷新会话权限" }));
  expect(await permissions.findByText("总负责人")).toBeTruthy();
  expect(permissions.getByText("全部普通项目")).toBeTruthy();
  expect(permissions.getByText("团队管理")).toBeTruthy();
  expect(permissions.queryByText("发布项目")).toBeNull();
  expect(permissions.getByText(/追加署名进展/)).toBeTruthy();
  expect(api.getSessionPermissions).toHaveBeenLastCalledWith("s1");
});

it("keeps agent history independent of appointments and limits ordinary sessions to their project", async () => {
  const base = { session_id: "s1", project_id: "p", positions: [], task_execution: true };
  vi.mocked(api.getSessionPermissions).mockResolvedValue({
    ...base, agent_id: "profile", project_name: "Iris", history_scope: "ordinary_projects",
  });
  const { navigate } = await renderDetail(detail(session("s1")));
  const permissions = within(screen.getByRole("region", { name: "会话权限" }));
  const toggle = permissions.getByRole("button", { name: "会话权限" });
  if (toggle.getAttribute("aria-expanded") === "false") fireEvent.click(toggle);
  expect(await permissions.findByText("Iris")).toBeTruthy();
  const allTasks = "全部任务的列表、说明、事项和摘要，含已归档任务";
  expect(permissions.getByText(allTasks)).toBeTruthy();
  expect(permissions.queryByText("任务管理")).toBeNull();
  expect(permissions.getByText("本人档案和全部普通项目")).toBeTruthy();
  expect(permissions.queryByText("项目管理")).toBeNull();
  expect(permissions.queryByText("会话调度")).toBeNull();
  expect(permissions.queryByText("职位任免")).toBeNull();
  vi.mocked(api.getSessionPermissions).mockResolvedValue({
    ...base, agent_id: null, project_name: "当前仓库", history_scope: "project",
  });
  const refresh = permissions.getByRole("button", { name: "刷新会话权限" });
  fireEvent.click(refresh);
  fireEvent.click(await permissions.findByRole("button", { name: "当前仓库" }));
  expect(navigate).toHaveBeenLastCalledWith({ view: "project", projectId: "p", initialTitle: "当前仓库" });
  expect(permissions.queryByText("本人档案和全部普通项目")).toBeNull();
  expect(permissions.getByText(allTasks)).toBeTruthy();
  const independent = { ...base, agent_id: null, project_id: null, project_name: null, history_scope: "self" as const };
  vi.mocked(api.getSessionPermissions).mockResolvedValue(independent);
  fireEvent.click(refresh);
  expect(await permissions.findByText("仅本会话")).toBeTruthy();
  expect(permissions.getByText(allTasks)).toBeTruthy();
  vi.mocked(api.getSessionPermissions).mockResolvedValue({ ...independent, task_execution: false });
  fireEvent.click(refresh);
  expect(await permissions.findByText("仅本会话")).toBeTruthy();
  expect(permissions.queryByText(allTasks)).toBeNull();
  expect(permissions.queryByText("任务执行")).toBeNull();
});

it("limits task management to the assigned task and respects custom labels", async () => {
  vi.mocked(api.getSessionPermissions).mockResolvedValue({
    session_id: "s1", agent_id: "agent-two", project_id: "p", project_name: "Quinn",
    history_scope: "ordinary_projects", task_execution: true,
    labels: { user: "用户", chief: "总负责人", member: "成员", project_lead: "项目负责人", task_lead: "验收人" },
    positions: [{ id: "lead", kind: "task_lead", name: "首版验证", target_id: "check" }],
  });
  const { navigate } = await renderDetail(detail(session("s1")));
  const permissions = within(screen.getByRole("region", { name: "会话权限" }));
  const toggle = permissions.getByRole("button", { name: "会话权限" });
  if (toggle.getAttribute("aria-expanded") === "false") fireEvent.click(toggle);
  expect(await permissions.findByText("验收人")).toBeTruthy();
  fireEvent.click(permissions.getByRole("button", { name: "首版验证" }));
  expect(navigate).toHaveBeenLastCalledWith({ view: "workstream", workstreamId: "check", initialTitle: "首版验证" });
  expect(permissions.getByText("任务管理")).toBeTruthy();
  expect(permissions.queryByText("职位任免")).toBeNull();
  expect(permissions.queryByText("会话调度")).toBeNull();

  vi.mocked(api.getSessionPermissions).mockResolvedValue({
    session_id: "s1", agent_id: "agent-two", project_id: "p", project_name: "Quinn",
    history_scope: "ordinary_projects", task_execution: true,
    positions: [
      { id: "lead", kind: "task_lead", name: "首版验证", target_id: "check" },
      { id: "one", kind: "project_lead", name: "A", target_id: "a" },
      { id: "two", kind: "project_lead", name: "B", target_id: "b" },
    ],
  });
  fireEvent.click(permissions.getByRole("button", { name: "刷新会话权限" }));
  expect(await permissions.findByText("任务负责人（任务的全部关联项目均由本人负责），须用户授权")).toBeTruthy();
  expect(permissions.getByRole("button", { name: "A" })).toBeTruthy();
  expect(permissions.getByRole("button", { name: "B" })).toBeTruthy();
  expect(permissions.getByText("任务负责人、项目负责人")).toBeTruthy();
});

it("keeps the compose action in the mailbox without a manual authorization button", async () => {
  await renderDetail(detail(session("me")));
  expect(screen.getByRole("button", { name: "写信" })).toBeTruthy();
  expect(screen.queryByRole("button", { name: "外部信箱授权" })).toBeNull();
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
  expect(screen.queryByRole("button", { name: "切换继续方式" })).toBeNull();
  unmount();

  // Antigravity Desktop: desktop only
  await renderDetail(detail(session("ag-1", { agent: "antigravity", source_kind: "antigravity_desktop" })));
  fireEvent.click(screen.getByRole("button", { name: "更多操作" }));
  expect(screen.getByRole("menuitem", { name: "在桌面应用中继续" })).toBeTruthy();
  expect(screen.queryByRole("button", { name: "在终端中继续" })).toBeNull();
  expect(screen.queryByRole("button", { name: "切换继续方式" })).toBeNull();
});

// 消息

it("previews the newest messages and links to the whole conversation", async () => {
  const me = session("me");
  const { navigate } = await renderDetail(detail(me, {
    messages: [{ ...message("me", 1173, "user", "最近的一句话"), ordinal: 419 }],
    ingested_message_sequence: 420,
  }));

  screen.getByText("最近消息");
  screen.getByText("最近的一句话");
  expect(screen.getByText("#419")).toBeTruthy();
  expect(screen.queryByText("#1173")).toBeNull();
  expect(screen.queryByText(/以上是最近/)).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "查看全部历史消息（共 420 条）" }));
  expect(navigate).toHaveBeenCalledWith({
    view: "session",
    sessionId: "me",
    entry: "conversation",
    initialTitle: "未命名会话",
    initialTool: "codex",
    initialTotal: 420,
  });
});

it("offers no conversation entry for a session that has no messages", async () => {
  await renderDetail(detail(session("me")));

  expect(screen.queryByRole("button", { name: /查看全部历史消息/ })).toBeNull();
  screen.getByText(/还没有同步消息/);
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
    latest_message_seq: 0, freshness: { refreshed_at: null, pending_messages: 0, history_rewritten_sessions: 0, unknown_coverage_sessions: 0, summary_changed_sessions: 0, scope_changed: false, pending: false },
    updated_at: null,
    pending: false,
    ...over,
  };
}

it("renders summary, supports copying, and updates context on pending increment", async () => {
  vi.mocked(api.getSessionContext).mockResolvedValue(contextView({
    fields: {
      summary: { items: [{ id: "SessionDetailView.test-item-1", title: "前端入口重构", description: "**正在重构前端入口**，删掉 Context Intelligence 开关。", details: ["下一步补测试。"] }] },
    },
    pending: true,
    revision: 3,
  }));
  await renderDetail(detail(session("me"), {
    messages: [message("me", 1, "user", "继续")],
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
  await screen.findByText(/使用 Codex/);
  fireEvent.click(screen.getByRole("button", { name: "开始后台提取" }));
  await waitFor(() => expect(api.updateSessionContext).toHaveBeenCalledWith("me"));
  await waitFor(() => expect(api.getSessionContext).toHaveBeenCalledTimes(2));
});

it("allows regenerating a current summary without pending messages", async () => {
  vi.mocked(api.getSessionContext).mockResolvedValue(contextView({
    fields: {
      summary: { items: [{ id: "SessionDetailView.test-item-2", title: "已完成", description: "", details: [] }] },
    },
    pending: false,
    revision: 1,
  }));
  await renderDetail(detail(session("me"), {
    messages: [message("me", 1, "user", "好了")],
  }));

  expect(screen.queryByRole("button", { name: "更新摘要" })).toBeNull();
  let finish!: (value: { session_id: string; status: "updated"; revision: number }) => void;
  vi.mocked(api.regenerateSessionContext).mockReturnValueOnce(new Promise(resolve => { finish = resolve; }));
  const regenerate = screen.getByRole("button", { name: "重新生成" });
  fireEvent.click(regenerate);
  await screen.findByText(/使用 Codex/);
  fireEvent.click(screen.getByRole("button", { name: "开始后台提取" }));
  expect(regenerate).toHaveProperty("disabled", true);
  await waitFor(() => expect(api.regenerateSessionContext).toHaveBeenCalledWith("me"));
  expect(api.updateSessionContext).not.toHaveBeenCalled();
  await act(async () => finish({ session_id: "me", status: "updated", revision: 2 }));
  await waitFor(() => expect(api.getSessionContext).toHaveBeenCalledTimes(2));
});

it("shows and copies structured Context failure details, retains across sync, and clears on session navigation", async () => {
  vi.mocked(api.getSessionContext).mockResolvedValue(contextView({ pending: true }));
  vi.mocked(api.updateSessionContext).mockRejectedValue({
    code: "stale_snapshot",
    message: "内容已变化，请重新更新",
    operation_id: "123e4567-e89b-12d3-a456-426614174000",
  });
  const writeText = vi.fn().mockResolvedValue(undefined);
  Object.defineProperty(navigator, "clipboard", { configurable: true, value: { writeText } });

  const { navigate, rerender } = await renderDetail(detail(session("session-a"), {
    messages: [message("session-a", 1, "user", "开始吧")],
  }));
  expect(screen.queryByRole("button", { name: "复制摘要" })).toBeNull();

  // 1. Shows error and copies error details
  fireEvent.click(screen.getByRole("button", { name: "更新摘要" }));
  await screen.findByText(/使用 Codex/);
  fireEvent.click(screen.getByRole("button", { name: "开始后台提取" }));
  const failure = "内容已变化，请重新更新 · 操作 ID 123e4567-e89b-12d3-a456-426614174000";
  await screen.findByText(failure);
  fireEvent.click(screen.getByRole("button", { name: "复制错误详情" }));
  await waitFor(() => expect(writeText).toHaveBeenCalledWith(
    "内容已变化，请重新更新\n错误代码：stale_snapshot\n操作 ID：123e4567-e89b-12d3-a456-426614174000",
  ));

  // 2. Retains error across background sync
  window.dispatchEvent(new Event("noending:sync"));
  await waitFor(() => expect(api.getSessionContext).toHaveBeenCalledTimes(2));
  expect(screen.getByText(failure)).toBeTruthy();

  // 3. Clears error on session navigation
  rerender(<SessionDetailView sessionId="session-b" navigate={navigate} />);
  await waitFor(() => expect(screen.queryByText(failure)).toBeNull());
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
  vi.mocked(api.updateSessionContext).mockResolvedValue({ status: "updated" } as never);
  vi.mocked(api.getSessionContext).mockResolvedValue(contextView({ pending: true }));
  await renderDetail(archivedDetail({ messages: [message("me", 1, "user", "归档后依然可生成摘要")] }));
  fireEvent.click(screen.getByRole("button", { name: "更多操作" }));
  screen.getByRole("menuitem", { name: "增量同步" });
  fireEvent.keyDown(screen.getByRole("menu"), { key: "Escape" });
  fireEvent.click(screen.getByRole("button", { name: "更新摘要" }));
  await screen.findByText(/使用 Codex/);
  fireEvent.click(screen.getByRole("button", { name: "开始后台提取" }));
  await waitFor(() => expect(api.updateSessionContext).toHaveBeenCalledWith("me"));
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
