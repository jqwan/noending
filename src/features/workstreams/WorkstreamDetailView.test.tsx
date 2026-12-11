import { clearReadResources } from "../../hooks/readResource";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import WorkstreamDetailView from "./WorkstreamDetailView";
import { clearWorkstreamDetailCache } from "./workstreamDetailCache";
import { api } from "../../api";
import { viewState } from "../../hooks/useViewState";
import type { Team, TeamPosition, WorkstreamContext, WorkstreamContextView } from "../../types";

// 只覆盖「页面把编辑入口收敛到弹窗」；命令怎么走由 WorkstreamFormModal.test.tsx 覆盖。
vi.mock("../../api", () => ({
  api: {
    getExtractionSettings: vi.fn(),
    latestSummaryDelegation: vi.fn(),
    getOperationStatus: vi.fn().mockResolvedValue([]),
    getSessionTerminalStates: vi.fn(async (ids: string[]) => Object.fromEntries(ids.map(id => [id, { available: true, reason: null }]))),
    getToolStatus: vi.fn().mockResolvedValue({}),
    continueSessionDesktop: vi.fn().mockResolvedValue({ uri: "x://y", note: "已打开" }),
    listTaskItems: vi.fn().mockResolvedValue([]),
    getWorkstreamContext: vi.fn(),
    collaborationRoomGet: vi.fn(),
    collaborationCandidates: vi.fn(),
    listTeams: vi.fn().mockResolvedValue({ teams: [], unreadable_teams: [] }),
    listTeamAgents: vi.fn().mockResolvedValue([]),
    changeTeam: vi.fn(),
    changeWorkstreamAgents: vi.fn(),
    getWorkstreamContextState: vi.fn().mockResolvedValue(null),
    regenerateWorkstreamContext: vi.fn(),
    updateWorkstreamContext: vi.fn().mockResolvedValue({
      workstream_id: "",
      status: "updated",
      context_revision: 1,
      processed_through_seq: 1,
      remaining_pending: 0,
    }),
    getDefaultTool: vi.fn().mockResolvedValue(null),
    updateWorkstream: vi.fn(),
    probeWorkspacePath: vi.fn().mockResolvedValue(null),
    listRecentWorkspacePaths: vi.fn().mockResolvedValue([]),
    listProjectCards: vi.fn().mockResolvedValue([]),
    setWorkstreamProjects: vi.fn().mockResolvedValue(undefined),
    restoreWorkstream: vi.fn().mockResolvedValue({ id: "w1", visibility: "normal" }),
    deleteWorkstreamPermanently: vi.fn().mockResolvedValue(undefined),
  },
}));

beforeEach(() => {
  clearReadResources();
  vi.mocked(api.listTeams).mockReset().mockResolvedValue({ teams: [], unreadable_teams: [] });
  vi.mocked(api.listTeamAgents).mockReset().mockResolvedValue([]);
  vi.mocked(api.changeTeam).mockReset();
  vi.mocked(api.latestSummaryDelegation).mockResolvedValue(null);
  vi.mocked(api.getExtractionSettings).mockResolvedValue({ tool: "codex", runtime: { model: null, effort: null, provider: null } });
  viewState.clear(); localStorage.clear();
  vi.mocked(api.collaborationRoomGet).mockResolvedValue({ task_id: "w1", title: "接口设计", room: null, run: null, members: [] });
  vi.mocked(api.collaborationCandidates).mockResolvedValue({ items: [], next_cursor: null });
  vi.mocked(api.getWorkstreamContext).mockReset().mockResolvedValue(context());
  vi.mocked(api.getWorkstreamContextState).mockReset().mockResolvedValue(contextState());
});
afterEach(() => {
  clearWorkstreamDetailCache();
  cleanup();
  vi.clearAllMocks();
});

function context(): WorkstreamContext {
  return {
    workstream: {
      id: "w1",
      title: "接口设计",
      description: "整理 API 设计",
      visibility: "normal",
      created_at: "2026-09-21T00:00:00+00:00",
      updated_at: "2026-09-21T00:00:00+00:00",
    },
    projects: [{id:"pr",name:"Main"}],
  };
}

function contextState(over: Partial<WorkstreamContextView> = {}): WorkstreamContextView {
  return {
    workstream_id: "w1",
    summary: { items: [{ id: "WorkstreamDetailView.test-item-1", title: "任务状态", description: "**当前进展**：接口设计已确定。", details: [] }] },
    updated_at: null,
    context_revision: 1,
    pending: false,
    processed_through_seq: 1, pending_messages: 0, freshness: { refreshed_at: null, pending_messages: 0, history_rewritten_sessions: 0, unknown_coverage_sessions: 0, summary_changed_sessions: 0, scope_changed: false, pending: false },
    ...over,
  };
}

async function renderDetail(navigate = vi.fn()) {
  vi.mocked(api.getWorkstreamContext).mockResolvedValue(context());
  // 逐个测试独立：默认「已是最新」，pending 用例自己覆盖。
  vi.mocked(api.getWorkstreamContextState).mockResolvedValue(contextState());
  render(<WorkstreamDetailView workstreamId="w1" navigate={navigate} goBack={vi.fn()} />);
  await screen.findByText("任务描述");
  return navigate;
}

it("restores collaboration summary immediately while the refreshed summary is still pending", async () => {
  const first = render(<WorkstreamDetailView workstreamId="w1" navigate={vi.fn()} goBack={vi.fn()} />);
  await screen.findByRole("heading", { name: "任务状态" });
  first.unmount();
  vi.mocked(api.getWorkstreamContextState).mockImplementation(() => new Promise(() => {}));
  render(<WorkstreamDetailView workstreamId="w1" navigate={vi.fn()} goBack={vi.fn()} />);
  expect(screen.getByRole("heading", { name: "任务状态" })).toBeTruthy();
  expect(screen.queryByText("正在读取摘要…")).toBeNull();
});

it("keeps the header and shared right-hand cards mounted and collapsed across task subpages", async () => {
  const props = { workstreamId: "w1", navigate: vi.fn(), goBack: vi.fn() };
  const page = render(<WorkstreamDetailView {...props} />);
  await screen.findByRole("heading", { name: "任务描述" });
  const panel = screen.getByRole("complementary", { name: "任务详情栏" });
  const cards = ["任务信息", /^关联项目（/, /^协作成员/];
  for (const name of cards) fireEvent.click(within(panel).getByRole("button", { name }));
  const edit = screen.getByRole("button", { name: "编辑任务" });
  edit.focus();
  page.rerender(<WorkstreamDetailView {...props} entry="collaboration" />);
  expect(document.activeElement).toBe(edit);
  expect(screen.getByRole("button", { name: "编辑任务" })).toBe(edit);
  await screen.findByRole("region", { name: "协作消息记录" });
  expect(screen.getByRole("complementary", { name: "任务详情栏" })).toBe(panel);
  for (const name of cards) expect(within(panel).getByRole("button", { name }).getAttribute("aria-expanded")).toBe("false");
  page.rerender(<WorkstreamDetailView {...props} />);
  expect(document.activeElement).toBe(edit);
  expect(screen.getByRole("heading", { name: /协作摘要/ })).toBeTruthy();
});

it("shows the task identity and copies its full ID", async () => {
  const originalClipboard = navigator.clipboard;
  const writeText = vi.fn().mockResolvedValue(undefined);
  Object.defineProperty(navigator, "clipboard", { configurable: true, value: { writeText } });
  try {
    const navigate = vi.fn();
    vi.mocked(api.getWorkstreamContext).mockResolvedValue({ ...context(), agents: [{ id:"mom", project_id: "agent-project", name: "Mom", archived:false },{id:"ned", project_id:"ned-project", name:"Ned", archived:false}] });
    render(<WorkstreamDetailView workstreamId="w1" navigate={navigate} goBack={vi.fn()} />);
    await screen.findByRole("button", { name: "Mom" });
    const info = screen.getByRole("heading", { name: "任务信息" }).closest("section")!;
    const agents = within(screen.getByRole("region",{name:"关注者列表"}));
    expect(agents.getByRole("button",{name:"Ned"})).toBeTruthy();
    fireEvent.click(agents.getByRole("button", { name: "Mom" }));
    expect(navigate).toHaveBeenCalledWith({ view: "project", entry: "agent", projectId: "agent-project", initialTitle: "Mom" });
    within(info).getByText("任务 ID");
    within(info).getByText("w1");
    fireEvent.click(within(info).getByRole("button", { name: "复制任务 ID" }));
    await waitFor(() => expect(writeText).toHaveBeenCalledWith("w1"));
    within(info).getByRole("button", { name: "已复制" });
  } finally {
    Object.defineProperty(navigator, "clipboard", { configurable: true, value: originalClipboard });
  }
});

it("appoints the task lead independently of task followers and updates the team view", async () => {
  const { default: TeamsRolesView } = await import("../teams/TeamsRolesView");
  const seat: TeamPosition = {
    id: "lead", kind: "task_lead", target_id: "w1", name: "接口设计", revision: "1",
    description: "", prompt: "", template: null, customized: false, members: [],
  };
  const follower = { id: "follower", name: "关注者小诺", project_id: "a1", archived: false };
  const lead = { id: "lead-agent", name: "负责人小安", project_id: "a2", archived: false };
  const team: Team = { id: "team", revision: "1", name: "团队", description: "", guidelines: "", positions: [seat] };
  vi.mocked(api.getWorkstreamContext).mockResolvedValue({ ...context(), agents: [follower] });
  vi.mocked(api.listTeams).mockResolvedValue({ teams: [team], unreadable_teams: [] });
  vi.mocked(api.listTeamAgents).mockResolvedValue([follower, lead]);
  vi.mocked(api.changeTeam).mockResolvedValue({ ...team, revision: "2", positions: [{ ...seat, members: [lead.id] }] });

  render(<><WorkstreamDetailView workstreamId="w1" navigate={vi.fn()} goBack={vi.fn()} />
    <TeamsRolesView navigate={vi.fn()} /></>);
  const detail = within(await screen.findByRole("region", { name: "任务负责人席位" }));
  const overview = within(await screen.findByRole("region", { name: "任务负责人列表" }));
  const followers = within(screen.getByRole("region", { name: "关注者列表" }));
  expect(overview.getByText("空缺")).toBeTruthy();
  expect(followers.getByRole("button", { name: follower.name })).toBeTruthy();

  fireEvent.click(detail.getByRole("button", { name: "分配智能体到 接口设计" }));
  fireEvent.click(await screen.findByRole("radio", { name: lead.name }));
  fireEvent.click(screen.getByRole("button", { name: "保存任命" }));
  expect(await detail.findByText(lead.name)).toBeTruthy();
  expect(await overview.findByText(lead.name)).toBeTruthy();
  expect(followers.queryByText(lead.name)).toBeNull();
  expect(api.changeWorkstreamAgents).not.toHaveBeenCalled();
  expect(api.changeTeam).toHaveBeenLastCalledWith({ id: team.id, revision: "1" }, {
    action: "set_members", position_id: seat.id, members: [lead.id],
  });
});

it("shows project session candidates and opens the chosen session's details", async () => {
  vi.mocked(api.collaborationCandidates).mockResolvedValue({ items: [{ session_id: "s1", title: "项目中的会话", project_id: "pr", agent_id: null, agent: "codex", wake_modes: ["terminal"], unavailable_reason: null }], next_cursor: null });
  const navigate = vi.fn();
  render(<WorkstreamDetailView workstreamId="w1" navigate={navigate} goBack={vi.fn()} />);

  await screen.findByText("任务描述");
  screen.getByRole("heading", { name: "协作成员" });
  fireEvent.click(screen.getByRole("button", { name: "选择成员" }));
  fireEvent.click(await screen.findByRole("button", { name: "项目中的会话" }));
  expect(navigate).toHaveBeenCalledWith(expect.objectContaining({ view: "session", sessionId: "s1" }));
});

it("lets an agent-only task select two of the agent's archive sessions", async () => {
  vi.mocked(api.getWorkstreamContext).mockResolvedValue({
    ...context(), projects: [], agents: [{ id: "mom", project_id: "mom-project", name: "Mom", archived: false }],
  });
  vi.mocked(api.collaborationCandidates).mockResolvedValue({ items: [
    { session_id: "s1", title: "Mom 的需求会话", project_id: "mom-project", agent_id: "mom", agent: "codex", wake_modes: ["terminal"], unavailable_reason: null },
    { session_id: "s2", title: "Mom 的验收会话", project_id: "mom-project", agent_id: "mom", agent: "codex", wake_modes: ["terminal"], unavailable_reason: null },
  ], next_cursor: null });
  render(<WorkstreamDetailView workstreamId="w1" navigate={vi.fn()} goBack={vi.fn()} />);

  fireEvent.click(await screen.findByRole("button", { name: "选择成员" }));
  const dialog = within(await screen.findByRole("dialog", { name: "选择协作成员" }));
  fireEvent.click(await dialog.findByRole("checkbox", { name: "Mom 的需求会话" }));
  fireEvent.click(dialog.getByRole("checkbox", { name: "Mom 的验收会话" }));
  expect(dialog.getAllByText("智能体 · Mom")).toHaveLength(2);
  expect(dialog.getByRole("heading", { name: "已选成员（2）" })).toBeTruthy();
  expect(dialog.getByRole("button", { name: "开启协作" })).toHaveProperty("disabled", false);
});

it("prefills the edit form with the current task and its linked project", async () => {
  await renderDetail();
  await act(async () => { fireEvent.click(screen.getByRole("button", { name: "编辑任务" })); });

  const dialog = screen.getByRole("dialog", { name: "编辑任务" });
  screen.getByDisplayValue("接口设计");
  screen.getByDisplayValue("整理 API 设计");
  within(dialog).getByText("Main");
  screen.getByRole("button", { name: "保存" });
  screen.getByRole("button", { name: "添加关联项目" });
});

it("shows 更新摘要 with the pending collaboration message count and calls the explicit update", async () => {
  vi.mocked(api.getWorkstreamContext).mockResolvedValue(context());
  const state: WorkstreamContextView = contextState({
    context_revision: 2,
    pending: true,
    pending_messages: 2, freshness: { refreshed_at: null, pending_messages: 0, history_rewritten_sessions: 0, unknown_coverage_sessions: 0, summary_changed_sessions: 0, scope_changed: false, pending: false },
  });
  vi.mocked(api.getWorkstreamContextState).mockResolvedValue(state);
  vi.mocked(api.updateWorkstreamContext).mockResolvedValue({
    workstream_id: "w1",
    status: "updated",
    context_revision: 3,
    processed_through_seq: 3,
    remaining_pending: 0,
  });
  render(<WorkstreamDetailView workstreamId="w1" navigate={vi.fn()} goBack={vi.fn()} />);
  await screen.findByText("任务描述");

  screen.getByText("有 2 条协作消息待整理");
  fireEvent.click(screen.getByRole("button", { name: "更新摘要" }));
  await screen.findByText(/使用 Codex/);
  fireEvent.click(screen.getByRole("button", { name: "开始后台提取" }));
  await waitFor(() => expect(api.updateWorkstreamContext).toHaveBeenCalledWith("w1"));
});

it("offers a copyable operation id after a structured Context update failure", async () => {
  vi.mocked(api.getWorkstreamContext).mockResolvedValue(context());
  vi.mocked(api.getWorkstreamContextState).mockResolvedValue(contextState({ pending: true, pending_messages: 1, freshness: { refreshed_at: null, pending_messages: 0, history_rewritten_sessions: 0, unknown_coverage_sessions: 0, summary_changed_sessions: 0, scope_changed: false, pending: false }, }));
  vi.mocked(api.updateWorkstreamContext).mockRejectedValue({
    code: "cli_timeout",
    message: "运行工具 CLI 超时，请重试或检查 CLI 状态。",
    operation_id: "123e4567-e89b-12d3-a456-426614174001",
  });
  const originalClipboard = navigator.clipboard;
  const writeText = vi.fn().mockResolvedValue(undefined);
  Object.defineProperty(navigator, "clipboard", { configurable: true, value: { writeText } });
  render(<WorkstreamDetailView workstreamId="w1" navigate={vi.fn()} goBack={vi.fn()} />);
  await screen.findByText("任务描述");

  fireEvent.click(screen.getByRole("button", { name: "更新摘要" }));
  await screen.findByText(/使用 Codex/);
  fireEvent.click(screen.getByRole("button", { name: "开始后台提取" }));
  await screen.findByText("运行工具 CLI 超时，请重试或检查 CLI 状态。");
  fireEvent.click(screen.getByRole("button", { name: "复制错误详情" }));
  await waitFor(() => expect(writeText).toHaveBeenCalledWith(
    "运行工具 CLI 超时，请重试或检查 CLI 状态。\n错误代码：cli_timeout\n操作 ID：123e4567-e89b-12d3-a456-426614174001",
  ));
  Object.defineProperty(navigator, "clipboard", { configurable: true, value: originalClipboard });
});

it("renders structured topics and regenerates through the separate action even when up to date", async () => {
  vi.mocked(api.regenerateWorkstreamContext).mockResolvedValue({ workstream_id: "w1", status: "updated", context_revision: 2, processed_through_seq: 1, remaining_pending: 0 });
  await renderDetail();
  const summary = within(screen.getByRole("heading", { name: /协作摘要/ }).closest("section")!);
  expect(summary.getByText("当前进展")).toBeTruthy();
  expect(summary.getByRole("button", { name: "复制摘要" })).toBeTruthy();
  expect(summary.queryByRole("button", { name: /编辑事项|新增事项|删除事项|更新摘要/ })).toBeNull();
  expect(screen.getByRole("button", { name: "新增事项" })).toBeTruthy();
  fireEvent.click(summary.getByRole("button", { name: "重新生成" }));
  await screen.findByText(/使用 Codex/);
  fireEvent.click(screen.getByRole("button", { name: "开始后台提取" }));
  await waitFor(() => expect(api.regenerateWorkstreamContext).toHaveBeenCalledWith("w1"));
  expect(api.updateWorkstreamContext).not.toHaveBeenCalled();
});

it("keeps the collaboration summary visible after an extraction failure", async () => {
  vi.mocked(api.getWorkstreamContextState).mockResolvedValue(contextState({ pending: true, pending_messages: 1 }));
  vi.mocked(api.updateWorkstreamContext).mockRejectedValue({code:"invalid_output",message:"无法完整读取消息"});
  render(<WorkstreamDetailView workstreamId="w1" navigate={vi.fn()} goBack={vi.fn()} />);
  fireEvent.click(await screen.findByRole("button", { name: "更新摘要" }));
  await screen.findByText(/使用 Codex/);
  fireEvent.click(screen.getByRole("button", { name: "开始后台提取" }));
  await screen.findByText(/无法完整读取消息/);
  expect(screen.getByRole("heading", { name: /协作摘要（1）/ })).toBeTruthy();
  expect(screen.getByText("当前进展")).toBeTruthy();
  await waitFor(() => expect((screen.getByRole("button", { name: "更新摘要" }) as HTMLButtonElement).disabled).toBe(false));
});

it("renders separate unarchive and permanent delete buttons when workstream is archived", async () => {
  const ctx = context();
  ctx.workstream.visibility = "archived";
  vi.mocked(api.getWorkstreamContext).mockResolvedValue(ctx);
  vi.mocked(api.getWorkstreamContextState).mockResolvedValue(contextState());
  render(<WorkstreamDetailView workstreamId="w1" navigate={vi.fn()} goBack={vi.fn()} />);
  await screen.findByText("任务描述");

  expect(screen.queryByRole("button", { name: "更多操作" })).toBeNull();
  const unarchiveBtn = screen.getByRole("button", { name: "取消归档" });
  const deleteBtn = screen.getByRole("button", { name: "永久删除" });
  expect(unarchiveBtn).toBeDefined();
  expect(deleteBtn).toBeDefined();

  // Clicking delete opens permanent delete modal without text confirmation input
  fireEvent.click(deleteBtn);
  const dialog = screen.getByRole("dialog", { name: "永久删除这项任务？" });
  expect(dialog).toBeDefined();
  expect(within(dialog).queryByRole("textbox")).toBeNull();
  within(dialog).getByText(/确定要永久删除/);

  // Directly clickable without typing title
  const confirmBtn = within(dialog).getByRole("button", { name: "永久删除" });
  expect((confirmBtn as HTMLButtonElement).disabled).toBe(false);
  fireEvent.click(confirmBtn);
  await waitFor(() => expect(api.deleteWorkstreamPermanently).toHaveBeenCalledWith("w1"));
});

it("allows associating projects directly from task detail page", async () => {
  const p1 = { id: "pr", name: "Main" } as any;
  const p2 = { id: "p2", name: "后端服务" } as any;
  vi.mocked(api.listProjectCards).mockResolvedValue([p1, p2]);
  await renderDetail();
  fireEvent.click(screen.getByRole("button", { name: "关联项目" }));
  const dialog = screen.getByRole("dialog", { name: "选择关联项目" });
  const checkboxMain = await within(dialog).findByRole("checkbox", { name: "Main" });
  const checkboxBackend = within(dialog).getByRole("checkbox", { name: "后端服务" });
  expect(checkboxMain).toHaveProperty("checked", true);
  expect(checkboxBackend).toHaveProperty("checked", false);
  fireEvent.click(checkboxBackend);
  expect(checkboxBackend).toHaveProperty("checked", true);
  fireEvent.click(within(dialog).getByRole("button", { name: "确定" }));
  await waitFor(() => expect(api.setWorkstreamProjects).toHaveBeenCalledWith("w1", ["pr", "p2"]));
  expect(screen.queryByRole("dialog", { name: "选择关联项目" })).toBeNull();
});
