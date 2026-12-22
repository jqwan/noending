import { invalidateTargets, removedTargets } from "../../app/removedTargets";
import { act, renderHook, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import WorkstreamsView from "./WorkstreamsView";
import { api } from "../../api";
import { viewState } from "../../hooks/useViewState";
import type { WorkstreamCardData } from "../../types";

const state = vi.hoisted(() => ({ cards: [] as WorkstreamCardData[], refresh: vi.fn() }));
vi.mock("./useWorkstreamCards", () => ({ useWorkstreamCards: () => ({ cards: state.cards, refresh: state.refresh, loadError: "" }) }));
vi.mock("../../api", () => ({ api: { matchObjects: vi.fn().mockResolvedValue([]), listWorkstreamCards: vi.fn(), taskWrite: vi.fn(), deleteWorkstreamPermanently: vi.fn() } }));
vi.mock("../../components/Toast", () => ({ showToast: vi.fn() }));
const card = (id: string, visibility: WorkstreamCardData["visibility"] = "normal"): WorkstreamCardData => ({ id, projects: [], title: id, description: "", visibility,  created_at: "", updated_at: "",  last_activity_at: null });
beforeEach(() => { Object.values(removedTargets).forEach(ids => ids.clear()); vi.clearAllMocks(); viewState.clear(); localStorage.clear(); state.cards = [card("普通任务"), card("归档甲", "archived"), card("归档乙", "archived")]; });
afterEach(cleanup);

it("uses the same searchable cards for both scopes with the correct toolbar actions", async () => {
  vi.mocked(api.matchObjects).mockResolvedValue(["归档甲"]);
  const navigate = vi.fn();
  const { rerender } = render(<WorkstreamsView navigate={navigate} actionSeq={0} />);
  const scopes = within(screen.getByRole("group", { name: "任务列表范围" }));
  const archived = scopes.getByRole("button", { name: "已归档", pressed: false });
  expect(scopes.getByRole("button", { name: "未归档", pressed: true })).toBeTruthy();
  expect(scopes.queryByRole("button", { name: "指令模板" })).toBeNull();
  fireEvent.click(archived);
  expect(navigate).toHaveBeenCalledWith({ view: "workstreams", scope: "archived" });
  screen.getByRole("button", { name: "新建任务" });
  expect(screen.queryByRole("button", { name: "删除全部" })).toBeNull();
  screen.getByRole("button", { name: "普通任务" });
  rerender(<WorkstreamsView navigate={navigate} scope="archived" actionSeq={0} />);
  expect(screen.queryByRole("button", { name: "新建任务" })).toBeNull();
  expect(screen.getAllByRole("button", { name: /^归档[甲乙]$/ })).toHaveLength(2);
  fireEvent.change(screen.getByRole("textbox", { name: "搜索任务" }), { target: { value: "甲" } });
  await screen.findByRole("button", { name: "永久删除归档甲" });
  expect(screen.queryByRole("button", { name: "归档乙" })).toBeNull();
});

it("delete all covers archived tasks even when the board is filtered", async () => {
  vi.mocked(api.deleteWorkstreamPermanently).mockResolvedValue(undefined);
  render(<WorkstreamsView navigate={() => {}} scope="archived" actionSeq={0} />);
  fireEvent.change(screen.getByRole("textbox", { name: "搜索任务" }), { target: { value: "甲" } });
  fireEvent.click(screen.getByRole("button", { name: "删除全部" }));
  const dialog = screen.getByRole("dialog");
  expect(dialog.textContent).toContain("2 个任务");
  fireEvent.click(within(dialog).getByRole("button", { name: "删除全部" }));
  await waitFor(() => expect(api.deleteWorkstreamPermanently).toHaveBeenCalledTimes(2));
  expect(api.deleteWorkstreamPermanently).toHaveBeenCalledWith("归档甲");
  expect(api.deleteWorkstreamPermanently).toHaveBeenCalledWith("归档乙");
  expect(api.deleteWorkstreamPermanently).not.toHaveBeenCalledWith("普通任务");
});

it("keeps card and list views available in both archive scopes", async () => {
  const navigate = vi.fn();
  const { rerender } = render(<WorkstreamsView navigate={navigate} actionSeq={0} />);
  expect(screen.getByRole("button", { name: "卡片视图" }).getAttribute("aria-pressed")).toBe("true");
  fireEvent.click(screen.getByRole("button", { name: "列表视图" }));
  expect(screen.getByRole("button", { name: "列表视图" }).getAttribute("aria-pressed")).toBe("true");
  fireEvent.click(screen.getByRole("button", { name: "归档普通任务" }));
  await waitFor(() => expect(api.taskWrite).toHaveBeenCalledWith("task_update",expect.objectContaining({task_id:"普通任务",visibility:"archived"}),expect.any(String)));
  rerender(<WorkstreamsView navigate={navigate} scope="archived" actionSeq={0} />);
  expect(screen.getByRole("button", { name: "列表视图" }).getAttribute("aria-pressed")).toBe("true");
  expect(screen.queryByRole("button", { name: "新建会话" })).toBeNull();
  screen.getByRole("button", { name: "取消归档归档甲" });
  screen.getByRole("button", { name: "永久删除归档甲" });
  fireEvent.click(screen.getByRole("button", { name: "卡片视图" }));
  expect(screen.getByRole("button", { name: "卡片视图" }).getAttribute("aria-pressed")).toBe("true");
});

it("shows and filters every related project in both board views", () => {
  const multiple = { ...card("跨项目任务"), projects: [{ id: "p-a", name: "项目甲" }, { id: "p-b", name: "项目乙" }] };
  state.cards = [multiple, card("无项目任务")];
  render(<WorkstreamsView navigate={() => {}} actionSeq={0} />);
  const projectFilter = screen.getByRole("button", { name: /^全部项目：/ });
  fireEvent.click(projectFilter);
  fireEvent.click(screen.getByRole("option", { name: "项目乙" }));
  screen.getByRole("button", { name: "跨项目任务" });
  expect(screen.queryByRole("button", { name: "新建会话" })).toBeNull();
  expect(screen.queryByRole("button", { name: "无项目任务" })).toBeNull();
  expect(screen.getByText("2 个项目")).toBeTruthy();
  expect(screen.getByTitle("项目甲、项目乙")).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: "列表视图" }));
  const listTask = screen.getByRole("button", { name: /跨项目任务.*项目甲.*项目乙/ });
  expect(within(listTask).getByText("项目甲")).toBeTruthy();
  expect(within(listTask).getByText("项目乙")).toBeTruthy();
  fireEvent.click(projectFilter);
  fireEvent.click(screen.getByRole("option", { name: "无项目" }));
  screen.getByText("无项目任务");
  expect(screen.queryByRole("button", { name: "新建会话" })).toBeNull();
  expect(screen.queryByText("跨项目任务")).toBeNull();
});

it("removes deleted tasks from the real board data source even when an old request returns", async () => {
  const { useWorkstreamCards, clearWorkstreamCardsCache } = await vi.importActual<typeof import("./useWorkstreamCards")>("./useWorkstreamCards");
  clearWorkstreamCardsCache();
  vi.mocked(api.listWorkstreamCards).mockResolvedValue([card("gone"), card("kept")]);
  const { result } = renderHook(() => useWorkstreamCards());
  await waitFor(() => expect(result.current.cards?.map(w => w.id)).toEqual(["gone", "kept"]));
  act(() => invalidateTargets({ workstreamIds: ["gone"] }));
  expect(result.current.cards?.map(w => w.id)).toEqual(["kept"]);
  await act(async () => {});
  expect(result.current.cards?.map(w => w.id)).toEqual(["kept"]);
});

it("filters actionable tasks consistently in cards and list without treating all live rounds as replies", () => {
  const counts = { total: 3, completed: 1, blocked: 0, review: 0 };
  state.cards = [
    { ...card("等待执行"), pending_count: 1, counts },
    { ...card("核对旧轮"), counts: { ...counts, checks: 1 } },
    { ...card("查看反馈"), counts: { ...counts, replies: 1 } },
    { ...card("回信关联"), counts: { ...counts, reconciliation: 2 } },
    { ...card("验收文档"), counts: { ...counts, review: 1, blocked: 1 } },
  ];
  render(<WorkstreamsView navigate={vi.fn()} actionSeq={0} />);
  expect(screen.getByText("等待执行")).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: "需关注 4" }));
  expect(screen.queryByText("等待执行")).toBeNull();
  expect(screen.getByText("待核实")).toBeTruthy();
  expect(screen.getByText("回信待核对")).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: "列表视图" }));
  expect(screen.getByRole("button", { name: /查看反馈.*有回信/ })).toBeTruthy();
  expect(screen.getByRole("button", { name: /验收文档.*待验收/ })).toBeTruthy();
  expect(screen.queryByText("等待执行")).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "清除筛选" }));
  expect(screen.getByText("等待执行")).toBeTruthy();
});

it("distinguishes ordinary session leads from unassigned tasks", () => {
  const lead = "项目会话 · abcdef12";
  state.cards = [
    {...card("已认领"), owner_agent_id:null, lead_session_id:"abcdef12-4567", owner_name:lead},
    card("待认领"),
  ];
  render(<WorkstreamsView navigate={vi.fn()} actionSeq={0} />);
  fireEvent.click(screen.getByRole("button",{name:/筛选负责人/}));
  fireEvent.click(screen.getByRole("option",{name:lead}));
  expect(screen.getByText("已认领")).toBeTruthy();
  expect(screen.queryByText("待认领")).toBeNull();
  fireEvent.click(screen.getByRole("button",{name:/筛选负责人/}));
  fireEvent.click(screen.getByRole("option",{name:"无负责人"}));
  expect(screen.getByText("待认领")).toBeTruthy();
  expect(screen.queryByText("已认领")).toBeNull();
});

it("filters same-name local and personal project associations independently", () => {
  state.cards = [
    { ...card("本机检查"), projects: [{id: "p", name: "应用"}] },
    { ...card("远端检查"), projects: [{id: "peer:desk:p", name: "应用", workspace: "工作站"}] },
  ];
  render(<WorkstreamsView navigate={vi.fn()} actionSeq={0} />);
  screen.getByTitle("应用 · 工作站");
  fireEvent.click(screen.getByRole("button", { name: /^全部项目：/ }));
  fireEvent.click(screen.getByRole("option", { name: /来自 工作站.*应用/ }));
  expect(screen.queryByText("本机检查")).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "列表视图" }));
  const row = within(screen.getByRole("button", { name: /^远端检查/ }));
  expect(row.getByRole("img", { name: "来自 工作站" })).toBeTruthy();
});
