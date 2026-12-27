import { invalidateTargets, removedTargets } from "../../app/removedTargets";
import { act, renderHook, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import WorkstreamsView from "./WorkstreamsView";
import { api } from "../../api";
import { viewState } from "../../hooks/useViewState";
import { createMemory } from "../../mobile/MobileApp";
import { createMobileApi } from "../../mobile/api";
import { LinkedProvider } from "../workspaces/linked";
import type { WorkstreamCardData } from "../../types";

const state = vi.hoisted(() => ({ cards: [] as WorkstreamCardData[], refresh: vi.fn() }));
vi.mock("./useWorkstreamCards", () => ({ clearWorkstreamCardsCache: vi.fn(), useWorkstreamCards: () => ({ cards: state.cards, refresh: state.refresh, loadError: "" }) }));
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
  const dialog = within(screen.getByRole("dialog", { name: "归档任务？" }));
  dialog.getByText(/撤销待发调度/);
  fireEvent.click(dialog.getByRole("button", { name: "取消" }));
  expect(api.taskWrite).not.toHaveBeenCalled();
  fireEvent.click(screen.getByRole("button", { name: "归档普通任务" }));
  fireEvent.click(screen.getByRole("button", { name: "归档" }));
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
  const multiple = { ...card("跨项目任务"), projects: [{ id: "p-a", name: "项目甲", is_agent: true }, { id: "p-b", name: "项目乙" }] };
  state.cards = [multiple, card("无项目任务")];
  render(<WorkstreamsView navigate={() => {}} actionSeq={0} />);
  expect(screen.getAllByRole("article")).toHaveLength(2);
  const projectFilter = screen.getByRole("button", { name: "筛选" });
  fireEvent.click(projectFilter);
  const agent = screen.getByRole("menuitemcheckbox", { name: "项目甲" });
  fireEvent.click(agent);
  screen.getByRole("button", { name: "跨项目任务" });
  expect(screen.queryByText("无项目任务")).toBeNull();
  fireEvent.click(agent);
  expect(screen.getAllByRole("article")).toHaveLength(2);
  fireEvent.click(screen.getByRole("menuitemcheckbox", { name: "项目乙" }));
  screen.getByRole("button", { name: "跨项目任务" });
  expect(screen.queryByRole("button", { name: "新建会话" })).toBeNull();
  expect(screen.queryByRole("button", { name: "无项目任务" })).toBeNull();
  expect(screen.getByText("2 个项目")).toBeTruthy();
  expect(screen.getByTitle("项目甲、项目乙")).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: "列表视图" }));
  const listTask = screen.getByRole("button", { name: /跨项目任务.*项目甲.*项目乙/ });
  expect(within(listTask).getByText("项目甲")).toBeTruthy();
  expect(within(listTask).getByText("项目乙")).toBeTruthy();
  fireEvent.click(screen.getByRole("menuitemcheckbox", { name: "项目乙" }));
  fireEvent.click(screen.getByRole("menuitemcheckbox", { name: "无项目" }));
  screen.getByText("无项目任务");
  expect(screen.queryByRole("button", { name: "新建会话" })).toBeNull();
  expect(screen.queryByText("跨项目任务")).toBeNull();
});

it("clears a combined empty filter without changing sort order, view or archive scope", () => {
  state.cards = [
    { ...card("Beta"), counts: { total: 1, completed: 0, blocked: 1, review: 0 } },
    card("Alpha"),
  ];
  const { rerender } = render(<WorkstreamsView navigate={vi.fn()} actionSeq={0} />);
  fireEvent.click(screen.getByRole("button", { name: "列表视图" }));
  fireEvent.click(screen.getByRole("button", { name: /^排序：/ }));
  fireEvent.click(screen.getByRole("menuitemradio", { name: "名称" }));
  fireEvent.click(screen.getByRole("button", { name: "筛选" }));
  fireEvent.click(screen.getByRole("menuitemcheckbox", { name: "未指定" }));
  fireEvent.click(screen.getByRole("menuitemcheckbox", { name: "待验收" }));
  screen.getByText("没有匹配的任务");
  screen.getByText("显示 0 / 共 2 项");
  expect(screen.queryByRole("article")).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "清除筛选" }));
  expect(screen.getAllByRole("article").map(row => within(row).getByText(/Alpha|Beta/).textContent))
    .toEqual(["Alpha", "Beta"]);
  screen.getByRole("button", { name: "列表视图", pressed: true });
  fireEvent.click(screen.getByRole("button", { name: "排序：名称" }));
  fireEvent.click(screen.getByRole("menuitemradio", { name: "降序" }));
  expect(screen.getAllByRole("article").map(row => within(row).getByText(/Alpha|Beta/).textContent))
    .toEqual(["Beta", "Alpha"]);
  expect(screen.queryByRole("button", { name: "清除筛选" })).toBeNull();
  rerender(<WorkstreamsView navigate={vi.fn()} actionSeq={0} scope="archived" />);
  screen.getByText("还没有已归档的任务");
  expect(screen.queryByRole("button", { name: "新建任务" })).toBeNull();
  expect(screen.getByRole("button", { name: "删除全部" })).toHaveProperty("disabled", true);
});

it("removes deleted tasks from the real board data source even when an old request returns", async () => {
  const { useWorkstreamCards, clearWorkstreamCardsCache } = await vi.importActual<typeof import("./useWorkstreamCards")>("./useWorkstreamCards");
  clearWorkstreamCardsCache();
  vi.mocked(api.listWorkstreamCards).mockResolvedValue([card("gone"), card("kept")]);
  const { result, rerender } = renderHook(() => useWorkstreamCards());
  await waitFor(() => expect(result.current.cards?.map(w => w.id)).toEqual(["gone", "kept"]));
  const revision = result.current.cards;
  rerender();
  expect(result.current.cards).toBe(revision);
  act(() => invalidateTargets({ workstreamIds: ["gone"] }));
  expect(result.current.cards?.map(w => w.id)).toEqual(["kept"]);
  await act(async () => {});
  expect(result.current.cards?.map(w => w.id)).toEqual(["kept"]);
});

it("shows attention badges in both views without hiding other tasks", () => {
  const counts = { total: 3, completed: 1, blocked: 0, review: 0 };
  state.cards = [
    { ...card("等待执行"), pending_count: 1, counts },
    { ...card("核对旧轮"), counts: { ...counts, checks: 1 } },
    { ...card("查看反馈"), counts: { ...counts, replies: 1 } },
    { ...card("验收文档"), counts: { ...counts, review: 1, blocked: 1, replies: 2 } },
  ];
  render(<WorkstreamsView navigate={vi.fn()} actionSeq={0} />);
  expect(screen.getByText("等待执行")).toBeTruthy();
  expect(screen.queryByRole("group", { name: "任务关注范围" })).toBeNull();
  expect(screen.queryByRole("button", { name: /^需关注/ })).toBeNull();
  expect(screen.getByText("待核实")).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: "列表视图" }));
  expect(screen.getByRole("button", { name: /查看反馈.*有回信/ })).toBeTruthy();
  expect(screen.getByRole("button", { name: /验收文档.*待验收/ })).toBeTruthy();
  expect(screen.queryByRole("button", { name: /等待执行.*有回信/ })).toBeNull();
  expect(screen.queryByRole("button", { name: /验收文档.*有回信/ })).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "筛选" }));
  fireEvent.click(screen.getByRole("menuitemcheckbox", { name: "待验收" }));
  expect(screen.getAllByRole("article")).toHaveLength(1);
  screen.getByText("验收文档");
  fireEvent.click(screen.getByRole("button", { name: "清除筛选" }));
  expect(screen.getByText("等待执行")).toBeTruthy();
});

it("filters sibling sessions and unassigned tasks independently", () => {
  const lead = "Mora · abcdef12";
  state.cards = [
    {...card("已认领"), lead_session_id:"abcdef12-4567", owner_name:lead},
    {...card("另一条会话"), lead_session_id:"bb741abc-4567", owner_name:"Mora · bb741abc"},
    card("待认领"),
  ];
  render(<WorkstreamsView navigate={vi.fn()} actionSeq={0} />);
  fireEvent.click(screen.getByRole("button",{name:"筛选"}));
  fireEvent.click(screen.getByRole("menuitemcheckbox",{name:lead}));
  expect(screen.getByText("已认领")).toBeTruthy();
  expect(screen.queryByText("另一条会话")).toBeNull();
  expect(screen.queryByText("待认领")).toBeNull();
  fireEvent.click(screen.getByRole("menuitemcheckbox", { name: lead }));
  fireEvent.click(screen.getByRole("menuitemcheckbox",{name:"未指定"}));
  expect(screen.getByText("待认领")).toBeTruthy();
  expect(screen.queryByText("已认领")).toBeNull();
});

it("keeps linked owners distinct when the same session ID has blocked tasks on both devices", async () => {
  const origin = "https://desk.test";
  const shared = { lead_session_id: "same-session", owner_name: "Mora",
    counts: { total: 1, completed: 0, blocked: 1, review: 0 } };
  state.cards = [{ ...card("本机任务"), ...shared }];
  const peer = createMobileApi(<T,>(path: string) => Promise.resolve((path === "/status"
    ? { authorized: true, device_id: "peer" }
    : path === "/projects" ? [{ id: "p", name: "代码" }, { id: "a", name: "设计", is_agent: true }]
    : path === "/tasks" ? [{ ...shared, id: "t", title: "互联任务", description: "", agent_project_name: "设计", project_ids: ["p", "a"] }] : []) as T), origin);
  const navigate = vi.fn();
  render(<LinkedProvider sources={[{ name: "工作站", origin, api: peer, memory: createMemory() }]}>
    <WorkstreamsView navigate={navigate} actionSeq={0} />
  </LinkedProvider>);
  await screen.findByText("互联任务");
  await screen.findByTitle("代码、设计");
  fireEvent.click(screen.getByRole("button", { name: "筛选" }));
  fireEvent.click(screen.getByRole("menuitemcheckbox", { name: "受阻" }));
  screen.getByText("显示 2 / 共 2 项");
  fireEvent.click(screen.getByRole("menuitemcheckbox", { name: /来自 工作站.*Mora/ }));
  screen.getByText("显示 1 / 共 2 项");
  expect(screen.queryByText("本机任务")).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "列表视图" }));
  screen.getByRole("button", { name: /互联任务.*代码.*设计/ });
  fireEvent.click(within(screen.getByRole("article")).getByRole("img", { name: "来自 工作站" }));
  expect(navigate).toHaveBeenCalledWith({ view: "linked", origin, target: { kind: "task", id: "t", title: "互联任务" } });
});

it("filters same-name local and personal project associations independently", () => {
  state.cards = [
    { ...card("本机检查"), projects: [{id: "p", name: "应用"}] },
    { ...card("远端检查"), projects: [{id: "peer:desk:p", name: "应用", workspace: "工作站"}] },
  ];
  render(<WorkstreamsView navigate={vi.fn()} actionSeq={0} />);
  screen.getByTitle("应用 · 工作站");
  fireEvent.click(screen.getByRole("button", { name: "筛选" }));
  fireEvent.click(screen.getByRole("menuitemcheckbox", { name: /来自 工作站.*应用/ }));
  expect(screen.queryByText("本机检查")).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "列表视图" }));
  const row = within(screen.getByRole("button", { name: /^远端检查/ }));
  expect(row.getByRole("img", { name: "来自 工作站" })).toBeTruthy();
});

it("does not show all when a selected project and lead disappear after refresh", () => {
  state.cards = [{ ...card("发布"), projects: [{ id: "p", name: "客户端" }], lead_session_id: "s", owner_name: "Mora" }];
  const view = render(<WorkstreamsView navigate={vi.fn()} actionSeq={0} />);
  fireEvent.click(screen.getByRole("button", { name: "筛选" }));
  fireEvent.click(screen.getByRole("menuitemcheckbox", { name: "客户端" }));
  fireEvent.click(screen.getByRole("menuitemcheckbox", { name: "Mora" }));
  state.cards = [card("发布")];
  view.rerender(<WorkstreamsView navigate={vi.fn()} actionSeq={0} />);
  screen.getByText("项目已不可用");
  screen.getByText("负责会话已不可用");
  screen.getByText("没有匹配的任务");
  fireEvent.click(screen.getByRole("button", { name: "清除筛选" }));
  screen.getByRole("button", { name: "发布" });
});

it("filters unmerged and conflicting development branches in card and list views", () => {
  const branch = {project_id:"p", branch:"feature", target:"main"};
  state.cards = [
    card("旧任务"),
    {...card("开发"), development:[{...branch,state:"pending_merge"}]},
    {...card("需处理"), development:[{...branch,state:"conflict"}]},
    {...card("完成"), development:[{...branch,state:"merged"}]},
  ];
  render(<WorkstreamsView navigate={vi.fn()} actionSeq={0} />);
  expect(screen.getByText("已合并")).toBeTruthy();
  fireEvent.click(screen.getByRole("button", {name:"筛选"}));
  fireEvent.click(screen.getByRole("menuitemcheckbox", {name:"待合并"}));
  expect(screen.getAllByRole("article")).toHaveLength(2);
  fireEvent.click(screen.getByRole("button", {name:"列表视图"}));
  screen.getByRole("button", {name:/开发.*待合并/});
  screen.getByRole("button", {name:/需处理.*合并冲突/});
  expect(screen.queryByText("已合并")).toBeNull();
});
