import { clearReadResources } from "../../hooks/readResource";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import WorkstreamDetailView from "./WorkstreamDetailView";
import { api } from "../../api";
import { viewState } from "../../hooks/useViewState";
import type { ProjectCardData, WorkstreamContextView } from "../../types";

// 只覆盖「页面把编辑入口收敛到弹窗」；命令怎么走由 WorkstreamFormModal.test.tsx 覆盖。
vi.mock("../../api", () => ({
  api: {
    taskRead:vi.fn(), taskWrite:vi.fn().mockResolvedValue({}),
    getExtractionSettings: vi.fn(),
    latestSummaryDelegation: vi.fn(),
    getOperationStatus: vi.fn().mockResolvedValue([]),
    getSessionTerminalStates: vi.fn(async (ids: string[]) => Object.fromEntries(ids.map(id => [id, { available: true, reason: null }]))),
    getToolStatus: vi.fn().mockResolvedValue({}),
    continueSessionDesktop: vi.fn().mockResolvedValue({ uri: "x://y", note: "已打开" }),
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
    probeWorkspacePath: vi.fn().mockResolvedValue(null),
    listRecentWorkspacePaths: vi.fn().mockResolvedValue([]),
    taskProjects: vi.fn().mockResolvedValue([]),
    listProjectCards: vi.fn().mockResolvedValue([]),
    deleteWorkstreamPermanently: vi.fn().mockResolvedValue(undefined),
  },
}));

beforeEach(() => {
  clearReadResources();
  vi.mocked(api.latestSummaryDelegation).mockResolvedValue(null);
  vi.mocked(api.getExtractionSettings).mockResolvedValue({ tool: "codex", runtime: { model: null, effort: null, provider: null } });
  viewState.clear(); localStorage.clear();
  vi.mocked(api.taskRead).mockReset().mockResolvedValue(context());
  vi.mocked(api.getWorkstreamContextState).mockReset().mockResolvedValue(contextState());
});
afterEach(() => {
  cleanup();
  vi.clearAllMocks();
});

function context() {
  return {
      id: "w1",
      title: "接口设计",
      description: "整理 API 设计",
      visibility: "normal",
      created_at: "2026-09-21T00:00:00+00:00",
      updated_at: "2026-09-21T00:00:00+00:00",
    items:[],dispatches:[],activities:[],can_manage:true,version:3,status:"active",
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
    processed_through_seq: 1, pending_messages: 0, freshness: { refreshed_at: null, pending_messages: 0, history_rewritten_sessions: 0, unknown_coverage_sessions: 0, scope_changed: false, pending: false },
    ...over,
  };
}

async function renderDetail(navigate = vi.fn()) {
  vi.mocked(api.taskRead).mockResolvedValue(context());
  // 逐个测试独立：默认「已是最新」，pending 用例自己覆盖。
  vi.mocked(api.getWorkstreamContextState).mockResolvedValue(contextState());
  render(<WorkstreamDetailView workstreamId="w1" navigate={navigate} goBack={vi.fn()} />);
  await screen.findByText("需求与验收标准");
  return navigate;
}

it("restores task summary immediately while the refreshed summary is still pending", async () => {
  const first = render(<WorkstreamDetailView workstreamId="w1" navigate={vi.fn()} goBack={vi.fn()} />);
  await screen.findByRole("heading", { name: "任务状态" });
  first.unmount();
  vi.mocked(api.getWorkstreamContextState).mockImplementation(() => new Promise(() => {}));
  render(<WorkstreamDetailView workstreamId="w1" navigate={vi.fn()} goBack={vi.fn()} />);
  expect(screen.getByRole("heading", { name: "任务状态" })).toBeTruthy();
  expect(screen.queryByText("正在读取摘要…")).toBeNull();
  await act(async () => {});
});

it("shows the task identity and copies its full ID", async () => {
  const originalClipboard = navigator.clipboard;
  const writeText = vi.fn().mockResolvedValue(undefined);
  Object.defineProperty(navigator, "clipboard", { configurable: true, value: { writeText } });
  try {
    const navigate = vi.fn();
    render(<WorkstreamDetailView workstreamId="w1" navigate={navigate} goBack={vi.fn()} />);
    const toggle = await screen.findByRole("button", { name: "标识信息" });
    expect(toggle.getAttribute("aria-expanded")).toBe("false");
    fireEvent.click(toggle);
    const info = toggle.closest("section")!;
    expect(screen.queryByRole("region", { name: "关注者列表" })).toBeNull();
    within(info).getByText("任务 ID");
    within(info).getByText("w1");
    fireEvent.click(within(info).getByRole("button", { name: "复制任务 ID" }));
    await waitFor(() => expect(writeText).toHaveBeenCalledWith("w1"));
    within(info).getByRole("button", { name: "已复制" });
  } finally {
    Object.defineProperty(navigator, "clipboard", { configurable: true, value: originalClipboard });
  }
});

it("prefills the edit form with the current task and its linked project", async () => {
  await renderDetail();
  fireEvent.click(screen.getByRole("button", { name: "更多操作" }));
  await act(async () => { fireEvent.click(screen.getByRole("menuitem", { name: "编辑任务" })); });

  const dialog = screen.getByRole("dialog", { name: "编辑任务" });
  screen.getByDisplayValue("接口设计");
  screen.getByDisplayValue("整理 API 设计");
  within(dialog).getByText("Main");
  screen.getByRole("button", { name: "保存" });
  screen.getByRole("button", { name: "添加关联项目" });
});

it("shows 更新摘要 with the pending task message count and calls the explicit update", async () => {
  vi.mocked(api.taskRead).mockResolvedValue(context());
  const state: WorkstreamContextView = contextState({
    context_revision: 2,
    pending: true,
    pending_messages: 2, freshness: { refreshed_at: null, pending_messages: 0, history_rewritten_sessions: 0, unknown_coverage_sessions: 0, scope_changed: false, pending: false },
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
  await screen.findByText("需求与验收标准");

  screen.getByText("有 2 条任务动态待整理");
  fireEvent.click(screen.getByRole("button", { name: "更新摘要" }));
  await screen.findByText(/使用 Codex/);
  fireEvent.click(screen.getByRole("button", { name: "开始后台提取" }));
  await waitFor(() => expect(api.updateWorkstreamContext).toHaveBeenCalledWith("w1"));
});

it("offers a copyable operation id after a structured Context update failure", async () => {
  vi.mocked(api.taskRead).mockResolvedValue(context());
  vi.mocked(api.getWorkstreamContextState).mockResolvedValue(contextState({ pending: true, pending_messages: 1, freshness: { refreshed_at: null, pending_messages: 0, history_rewritten_sessions: 0, unknown_coverage_sessions: 0, scope_changed: false, pending: false }, }));
  vi.mocked(api.updateWorkstreamContext).mockRejectedValue({
    code: "cli_timeout",
    message: "运行工具 CLI 超时，请重试或检查 CLI 状态。",
    operation_id: "123e4567-e89b-12d3-a456-426614174001",
  });
  const originalClipboard = navigator.clipboard;
  const writeText = vi.fn().mockResolvedValue(undefined);
  Object.defineProperty(navigator, "clipboard", { configurable: true, value: { writeText } });
  render(<WorkstreamDetailView workstreamId="w1" navigate={vi.fn()} goBack={vi.fn()} />);
  await screen.findByText("需求与验收标准");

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
  const summary = within(screen.getByRole("heading", { name: /任务摘要/ }).closest("section")!);
  expect(summary.getByText("当前进展")).toBeTruthy();
  expect(summary.getByRole("button", { name: "复制摘要" })).toBeTruthy();
  expect(summary.queryByRole("button", { name: /编辑事项|新增事项|删除事项|更新摘要/ })).toBeNull();
  expect(screen.getByRole("button", { name: "新建事项" })).toBeTruthy();
  fireEvent.click(summary.getByRole("button", { name: "重新生成" }));
  await screen.findByText(/使用 Codex/);
  fireEvent.click(screen.getByRole("button", { name: "开始后台提取" }));
  await waitFor(() => expect(api.regenerateWorkstreamContext).toHaveBeenCalledWith("w1"));
  expect(api.updateWorkstreamContext).not.toHaveBeenCalled();
});

it("keeps the task summary visible after an extraction failure", async () => {
  vi.mocked(api.getWorkstreamContextState).mockResolvedValue(contextState({ pending: true, pending_messages: 1 }));
  vi.mocked(api.updateWorkstreamContext).mockRejectedValue({code:"invalid_output",message:"无法完整读取消息"});
  render(<WorkstreamDetailView workstreamId="w1" navigate={vi.fn()} goBack={vi.fn()} />);
  fireEvent.click(await screen.findByRole("button", { name: "更新摘要" }));
  await screen.findByText(/使用 Codex/);
  fireEvent.click(screen.getByRole("button", { name: "开始后台提取" }));
  await screen.findByText(/无法完整读取消息/);
  expect(screen.getByRole("heading", { name: /任务摘要（1）/ })).toBeTruthy();
  expect(within(screen.getByRole("heading",{name:/任务摘要/}).closest("section")!).getByText("当前进展")).toBeTruthy();
  await waitFor(() => expect((screen.getByRole("button", { name: "更新摘要" }) as HTMLButtonElement).disabled).toBe(false));
});

it("offers unarchive and permanent delete in the archived task menu", async () => {
  const ctx = context();
  ctx.visibility = "archived";
  vi.mocked(api.taskRead).mockResolvedValue(ctx);
  vi.mocked(api.getWorkstreamContextState).mockResolvedValue(contextState());
  render(<WorkstreamDetailView workstreamId="w1" navigate={vi.fn()} goBack={vi.fn()} />);
  await screen.findByText("需求与验收标准");

  fireEvent.click(screen.getByRole("button", { name: "更多操作" }));
  const unarchiveBtn = screen.getByRole("menuitem", { name: "取消归档" });
  const deleteBtn = screen.getByRole("menuitem", { name: "永久删除" });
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
  await waitFor(() => expect(api.taskWrite).toHaveBeenCalledWith("task_update",{task_id:"w1",version:3,project_ids:["pr","p2"]},expect.any(String)));
  expect(screen.queryByRole("dialog", { name: "选择关联项目" })).toBeNull();
});

function twoItems() {
  const rows = ["检查配置", "复测同步"].map((title, i) => ({
    id: "item-" + i, title, status: i ? "review" : "blocked", revision: 1, result_version: "r1",
    evidence: "运行报告", description: "可恢复", next_step: "", progress: "",
  }));
  return { ...context(), items: rows };
}

it("keeps the list and both panel scroll positions while switching items, hiding and refreshing", async () => {
  vi.mocked(api.taskRead).mockResolvedValue(twoItems());
  vi.mocked(api.getWorkstreamContextState).mockResolvedValue(contextState());
  render(<WorkstreamDetailView workstreamId="w1" navigate={vi.fn()} goBack={vi.fn()} />);
  const list = await screen.findByRole("region", { name: "任务事项列表" });
  list.scrollTop = 39;
  fireEvent.click(within(list).getByRole("button", { name: /复测同步/ }));
  const item = screen.getByRole("region", { name: "事项详情" });
  expect(within(item).getByText("复测同步")).toBeTruthy();
  expect(screen.queryByRole("dialog")).toBeNull();
  const scroll = item.parentElement!;
  scroll.scrollTop = 88;
  fireEvent.click(screen.getByRole("button", { name: "资料" }));
  const info = screen.getByRole("region", { name: "任务信息" }).parentElement!;
  info.scrollTop = 22;
  fireEvent.click(screen.getByRole("button", { name: "收起详情栏" }));
  fireEvent.click(screen.getByRole("button", { name: "展开详情栏" }));
  expect(screen.getByRole("button", { name: "资料", pressed: true })).toBeTruthy();
  expect(info.scrollTop).toBe(22);
  fireEvent.click(screen.getByRole("button", { name: "事项" }));
  expect(screen.getByRole("region", { name: "事项详情" })).toBe(item);
  expect(scroll.scrollTop).toBe(88);
  fireEvent.click(screen.getByRole("button", { name: "收起详情栏" }));
  fireEvent.click(within(list).getByRole("button", { name: /检查配置/ }));
  expect(screen.getByRole("button", { name: "事项", pressed: true })).toBeTruthy();
  expect(scroll.scrollTop).toBe(0);
  expect(screen.getByRole("region", { name: "任务事项列表" })).toBe(list);
  expect(list.scrollTop).toBe(39);
  const updated = twoItems();
  updated.items.reverse();
  updated.items[1].progress = "已核对配置";
  vi.mocked(api.taskRead).mockResolvedValue(updated);
  fireEvent(window, new Event("focus"));
  expect(await within(scroll).findByText("已核对配置")).toBeTruthy();
  expect(within(scroll).getByText("检查配置")).toBeTruthy();
  expect(list.scrollTop).toBe(39);
});

it("opens a narrow deep link as a standalone item and returns without changing the split preference", async () => {
  const width = vi.spyOn(HTMLElement.prototype, "clientWidth", "get").mockReturnValue(410);
  try {
    viewState.set("details.task.panel", false);
    vi.mocked(api.taskRead).mockResolvedValue(twoItems());
    vi.mocked(api.getWorkstreamContextState).mockResolvedValue(contextState());
    render(<WorkstreamDetailView workstreamId="w1" navigate={vi.fn()} goBack={vi.fn()} itemId="item-1" />);
    const panel = await screen.findByRole("region", { name: "事项详情" });
    expect(within(panel).getByText("复测同步")).toBeTruthy();
    expect(screen.queryByRole("separator", { name: "详情栏宽度" })).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "返回主区" }));
    expect(screen.queryByRole("region", { name: "事项详情" })).toBeNull();
    expect(screen.getByRole("region", { name: "任务事项列表" })).toBeTruthy();
    expect(viewState.get("details.task.panel")).toBe(false);
  } finally {
    width.mockRestore();
  }
});

it("keeps a same-name peer project out of local navigation and allows explicit removal", async () => {
  const navigate = vi.fn();
  const local = { id: "pr", name: "Main" };
  const remote = { id: "peer:desk:pr", name: "Main", workspace: "工作站" };
  vi.mocked(api.taskRead).mockResolvedValue({ ...context(), projects: [local, remote] });
  vi.mocked(api.listProjectCards).mockResolvedValue([{ ...local } as ProjectCardData]);
  render(<WorkstreamDetailView workstreamId="w1" navigate={navigate} goBack={vi.fn()} />);
  const rows = within(await screen.findByRole("region", { name: "关联项目列表" }));
  expect(rows.getAllByText("Main")).toHaveLength(2);
  expect(rows.getByRole("img", { name: "来自 工作站" })).toBeTruthy();
  fireEvent.click(rows.getByRole("button"));
  expect(navigate).toHaveBeenCalledWith({ view: "project", projectId: "pr", initialTitle: "Main" });
  fireEvent.click(screen.getByRole("button", { name: "关联项目" }));
  const dialog = within(screen.getByRole("dialog", { name: "选择关联项目" }));
  await dialog.findByRole("checkbox", { name: "Main" });
  const peer = dialog.getByRole("checkbox", { name: "Main · 工作站" });
  expect(peer).toHaveProperty("checked", true);
  fireEvent.click(peer);
  fireEvent.click(dialog.getByRole("button", { name: "确定" }));
  await waitFor(() => expect(api.taskWrite).toHaveBeenCalledWith("task_update",
    {task_id:"w1", version:3, project_ids:["pr"]}, expect.any(String)));
});
