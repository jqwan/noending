import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { api } from "../../api";
import { deferred } from "../../test/deferred";
import { prepareNavigation } from "../../app/navigation";
import { removedTargets } from "../../app/removedTargets";
import { notifyDataChanged } from "../../app/routes";
import { clearReadResources } from "../../hooks/readResource";
import { viewState } from "../../hooks/useViewState";
import type { Idea, OverviewTask, WorkstreamCardData } from "../../types";
import WorkOverview from "./WorkOverview";

vi.mock("../../api", () => ({ api: { listOverviewTasks: vi.fn(), recentIdeas: vi.fn() } }));

const date = "2026-12-20T10:00:00Z";
const task = (title: string, fields: Partial<WorkstreamCardData & OverviewTask> = {}): WorkstreamCardData & OverviewTask => ({
  id: title, title, description: "任务描述原文", status: "active", visibility: "normal", projects: [],
  created_at: date, updated_at: date, last_activity_at: date, ...fields,
});
const idea: Idea = {
  id: "idea1", title: "提议", body: "想法原文", project_id: null, project_name: null,
  source_session_id: "source", source_name: "来源会话", revision: 1, created_at: date, updated_at: date,
};
const counts = { total: 4, completed: 1, cancelled: 1, review: 0, blocked: 0 };

afterEach(() => {
  cleanup(); vi.resetAllMocks(); clearReadResources(); viewState.clear(); localStorage.clear();
  removedTargets.workstreams.clear(); removedTargets.ideas.clear();
});

it("separates decisions from routine in-flight work and opens the right objects without rendering private content", async () => {
  vi.mocked(api.listOverviewTasks).mockResolvedValue([
    task("等待执行", { pending_count: 2, counts }),
    task("编译中断", { counts: { ...counts, issues: 1 }, incident: { item_id: "build", cause: "执行终端已退出" } }),
    task("核对交付", { counts: { ...counts, blocked: 1, checks: 1 },
      projects: [{ id: "p", name: "客户端" }, { id: "peer:other:id", name: "服务端", workspace: "远端" }] }),
    task("交接", { needs_takeover: true, lead_session_id: "old" }),
    task("待收尾", { pending_count: 0, counts: { ...counts, completed: 3 } }),
    task("未交付成果", { status: "completed", cleanup_issue: "有未提交成果", delivery_incomplete: true }),
    task("历史清理", { status: "completed", cleanup_issue: "有未跟踪或忽略的文件" }),
    task("已交付", { status: "completed", closed_at: date }),
    task("旧任务刚更新", { status: "completed", updated_at: "2026-12-21T06:00:00Z", closed_at: "2026-12-10T06:00:00Z" }),
    task("草稿", { status: "draft", needs_takeover: true }),
    task("撤销待核实", { status: "cancelled", counts: { ...counts, checks: 1 } }),
    task("已取消", { status: "cancelled" }), task("已归档", { visibility: "archived" }),
  ]);
  vi.mocked(api.recentIdeas).mockResolvedValue({items:[idea],next_cursor:null});
  const navigate = vi.fn();
  await prepareNavigation({ view: "overview" });
  render(<WorkOverview navigate={navigate} />);
  const pending = within(screen.getByRole("region", { name: "待处理列表" }));
  expect(pending.getAllByRole("button")).toHaveLength(7);
  pending.getByRole("button", { name: /未交付成果.*交付不完整/ });
  fireEvent.click(pending.getByText("有未跟踪或忽略的文件"));
  expect(navigate).toHaveBeenCalledWith(expect.objectContaining({ workstreamId: "历史清理" }));
  pending.getByRole("button", { name: /历史清理.*清理受阻/ });
  expect(pending.getByRole("button", { name: /撤销待核实.*待核实/ })).toBeTruthy();
  expect(pending.getByRole("button", { name: /编译中断.*派工异常/ })).toBeTruthy();
  fireEvent.click(pending.getByText("执行终端已退出"));
  expect(navigate).toHaveBeenCalledWith(expect.objectContaining({ view: "workstream", itemId: "build" }));
  expect(pending.getByText("待交接")).toBeTruthy();
  expect(pending.getByText("待交付")).toBeTruthy();
  const check = pending.getByRole("button", { name: /核对交付.*待核实.*受阻/ });
  expect(check.textContent).toContain("客户端、服务端 · 远端");
  const running = within(screen.getByRole("region", { name: "进行中列表" }));
  expect(running.getByRole("button").textContent).toContain("等待执行");
  expect(running.getByRole("progressbar")).toHaveProperty("max", 3);
  const completed = within(screen.getByRole("region", { name: "近期交付列表" })).getAllByRole("button");
  expect(completed[0].textContent).toContain("已交付");
  expect(completed[1].textContent).toContain("旧任务刚更新");
  expect(screen.queryByText(/原文|来源会话|已归档|已取消|草稿/)).toBeNull();
  fireEvent.click(check);
  expect(navigate).toHaveBeenLastCalledWith({ view: "workstream", workstreamId: "核对交付", initialTitle: "核对交付" });
  fireEvent.click(screen.getByRole("button", { name: /提议/ }));
  expect(navigate).toHaveBeenLastCalledWith({ view: "idea", ideaId: "idea1", initialTitle: "提议" });
});

it("limits recent entries after sorting and excludes removed objects on refresh", async () => {
  const rows = Array.from({ length: 7 }, (_, i) => ({ ...idea, id: String(i), title: "笔记" + i, updated_at: `2026-12-2${i}T12:00:00Z` }));
  vi.mocked(api.recentIdeas).mockResolvedValue({items:rows.slice(2),next_cursor:5});
  vi.mocked(api.listOverviewTasks).mockResolvedValue([task("运行中")]);
  const navigate = vi.fn();
  render(<WorkOverview navigate={navigate} />);
  const list = within(await screen.findByRole("region", { name: "想法列表" }));
  expect(list.getAllByRole("button").map(row => row.textContent?.slice(0, 3))).toEqual(["笔记6", "笔记5", "笔记4", "笔记3", "笔记2"]);
  for (const label of ["任务看板", "全部想法"]) {
    const button = screen.getByRole("button", { name: label });
    expect(button.title).toBe(label);
    expect(button.textContent).toBe("");
    expect(button.querySelector("svg")).toBeTruthy();
    fireEvent.click(button);
  }
  expect(navigate).toHaveBeenNthCalledWith(1, { view: "workstreams" });
  expect(navigate).toHaveBeenNthCalledWith(2, { view: "templates", tab: "ideas" });
  vi.mocked(api.recentIdeas).mockResolvedValue({items:rows.slice(1,6),next_cursor:5});
  removedTargets.ideas.add("6");
  removedTargets.workstreams.add("运行中");
  await act(async () => notifyDataChanged([]));
  expect(list.getByText("笔记1")).toBeTruthy();
  expect(list.queryByText("笔记6")).toBeNull();
  expect(screen.getByText("暂无进行中的任务")).toBeTruthy();
});

it("keeps ideas available on task failure, retries independently and preserves a good snapshot on refresh error", async () => {
  vi.mocked(api.listOverviewTasks).mockRejectedValueOnce(new Error("内部路径")).mockResolvedValue([]);
  vi.mocked(api.recentIdeas).mockResolvedValue({items:[idea],next_cursor:null});
  render(<WorkOverview navigate={vi.fn()} />);
  const alert = await screen.findByRole("alert");
  expect(alert.textContent).not.toContain("内部路径");
  expect(screen.getByText("提议")).toBeTruthy();
  expect(screen.queryByText("暂无进行中的任务")).toBeNull();
  fireEvent.click(within(alert).getByRole("button", { name: "重试读取" }));
  expect(await screen.findByText("暂无进行中的任务")).toBeTruthy();
  vi.mocked(api.recentIdeas).mockRejectedValueOnce(new Error("暂不可用"));
  vi.mocked(api.listOverviewTasks).mockResolvedValue([task("更新任务")]);
  fireEvent.click(screen.getByRole("button", { name: "刷新工作概览" }));
  expect(await screen.findByText("更新任务")).toBeTruthy();
  expect(screen.getByRole("alert").textContent).toContain("想法刷新失败");
  expect(screen.getByText("提议")).toBeTruthy();
  vi.mocked(api.recentIdeas).mockResolvedValue({items:[],next_cursor:null});
  fireEvent.click(screen.getByRole("button", { name: "重试读取" }));
  expect(await screen.findByText("暂无想法")).toBeTruthy();
});

it("does not lose a delivery that arrives during the initial overview read", async () => {
  const old = deferred<WorkstreamCardData[]>();
  vi.mocked(api.listOverviewTasks).mockReturnValueOnce(old.promise).mockResolvedValue([
    task("刚送验", { counts: { ...counts, review: 1 } }),
  ]);
  vi.mocked(api.recentIdeas).mockResolvedValue({items:[],next_cursor:null});
  render(<WorkOverview navigate={vi.fn()} />);
  await waitFor(() => expect(api.listOverviewTasks).toHaveBeenCalledTimes(1));
  act(() => { notifyDataChanged([]); notifyDataChanged([]); });
  await act(async () => old.resolve([task("过时进度")]));
  expect(await screen.findByText("刚送验")).toBeTruthy();
  expect(screen.queryByText("过时进度")).toBeNull();
  expect(api.listOverviewTasks).toHaveBeenCalledTimes(2);
});

it("waits for both empty sources and offers the two boards without duplicating session creation", async () => {
  const pending = deferred<OverviewTask[]>();
  vi.mocked(api.listOverviewTasks).mockReturnValue(pending.promise);
  vi.mocked(api.recentIdeas).mockResolvedValue({ items: [], next_cursor: null });
  const navigate = vi.fn();
  render(<WorkOverview navigate={navigate} />);
  await screen.findByRole("status", { name: "正在读取列表" });
  expect(screen.queryByText(/暂无/)).toBeNull();
  await act(async () => pending.resolve([]));
  expect(screen.getByText("暂无任务和想法")).toBeTruthy();
  expect(screen.queryByRole("button", { name: /新建/ })).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "任务看板" }));
  expect(navigate).toHaveBeenLastCalledWith({ view: "workstreams" });
  fireEvent.click(screen.getByRole("button", { name: "全部想法" }));
  expect(navigate).toHaveBeenLastCalledWith({ view: "templates", tab: "ideas" });
});
