import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { createMobileApi } from "../../mobile/api";
import { createMemory } from "../../mobile/MobileApp";
import { viewState } from "../../hooks/useViewState";
import { api } from "../../api";
import type { LinkedSource } from "./linked";
import type { Destination } from "./clients";
import LinkedBoardDetail from "./LinkedBoardDetail";

beforeEach(() => { viewState.clear(); localStorage.clear(); });
afterEach(() => { cleanup(); vi.restoreAllMocks(); });
const origin = "https://desk.example.ts.net";
function fixture() {
  const navigate = vi.fn();
  const call = vi.fn(async (path: string, _body?: unknown, device?: string): Promise<unknown> => {
    if (device !== "grant") throw Error("unbound");
    if (path === "/tasks/t") return { id: "t", title: "检查", description: "", lead_session_id: "s", owner_name: "行舟 · s", created_at: "2026-12-22T15:00:00Z",
      status: "active", priority: "high", due_at: "2026-12-29", items: [
      { id: "i", title: "验收互联", self_completed: false, status: "active", blocked:true },
      { id: "done", title: "整理方案", self_completed: true, status: "completed" },
      { id: "old", title: "原计划", self_completed: false, status: "cancelled" },
    ] };
    throw Error(path);
  });
  const source: LinkedSource = {
    origin, name: "desk", api: createMobileApi(<T,>(...args: Parameters<typeof call>) => call(...args) as Promise<T>, origin),
    grant: "grant", memory: createMemory(), state: "online",
    access: { authorized: true, device_id: "grant", device_name: "desk", pairing_state: "approved" },
    agents: [{ id: "a", name: "行舟", project_id: "p2" }],
    projects: [{ id: "p", name: "代码" }, { id: "p2", name: "行舟" }],
    sessions: [{ id: "s", project_id: "p", agent: "codex", activity: null, archived_at: null,
      last_activity_at: null, live: true, title: "检查工作" }],
    tasks: [{ id: "t", title: "检查", description: "", project_ids: ["p"] },
      { id: "internal", title: "整理档案", description: "", project_ids: ["p2"], agent_project_name: "行舟" }],
  };
  const element = (target: Destination = { kind: "project", id: "p" }) =>
    <LinkedBoardDetail route={{ view: "linked", origin, target }} source={source} navigate={navigate} />;
  return { call, navigate, source, element };
}

it("opens linked projects and tasks without exposing file browsing", async () => {
  const local = vi.spyOn(api, "listProjectFiles");
  const { navigate, element, source, call } = fixture();
  Object.assign(source.access!, { allow_terminal_control: true });
  const board = render(element());
  expect(screen.queryByRole("button", { name: /新建会话|终端/ })).toBeNull();
  fireEvent.click(screen.getByText("检查工作"));
  expect(navigate).toHaveBeenCalledWith({ view: "linked", origin, target: { kind: "session", id: "s", title: "检查工作" } });
  expect(screen.queryByRole("button",{name:"文件"})).toBeNull();
  expect(call.mock.calls.some(([path]) => path.includes("/files"))).toBe(false);
  expect(local).not.toHaveBeenCalled();
  expect(screen.queryByRole("button", { name: "新建会话" })).toBeNull();
  fireEvent.click(screen.getByText("检查"));
  expect(navigate).toHaveBeenLastCalledWith({ view: "linked", origin, target: { kind: "task", id: "t", title: "检查" } });
  board.rerender(element({ kind: "task", id: "t" }));
  await screen.findByText("验收互联");
  screen.getByText("创建时间");
  screen.getByText("高优先级");
  screen.getByText("2026-12-29 截止");
  expect(screen.queryByText("截止日期")).toBeNull();
  fireEvent.click(screen.getByRole("button", {name:"行舟 · s"}));
  expect(navigate).toHaveBeenLastCalledWith({view:"linked", origin, target:{kind:"session", id:"s", title:"行舟 · s"}});
  screen.getByText("受阻");
  screen.getByText("整理方案");
  screen.getByText("负责人自办");
  expect(screen.queryByRole("button", {name:"整理方案"})).toBeNull();
  expect(screen.queryByText("原计划")).toBeNull();
  fireEvent.click(screen.getByRole("button", {name:/筛选事项/}));
  fireEvent.click(screen.getByRole("option", {name:"已取消 1"}));
  screen.getByText("原计划");
  expect(screen.queryByText("负责人自办")).toBeNull();
  expect(screen.queryByRole("button", {name:"重新打开事项"})).toBeNull();
  board.rerender(element({ kind: "agent", id: "a" }));
  await screen.findByText("智能体 ID");
  fireEvent.click(screen.getByText("整理档案"));
  expect(navigate).toHaveBeenLastCalledWith({ view: "linked", origin, target: { kind: "task", id: "internal", title: "整理档案" } });
  expect(screen.queryByText("检查")).toBeNull();
  expect(call.mock.calls.some(([path]) => path.includes("p2"))).toBe(false);
});

it.each([false, true])("shows pending stop checks on collapsed linked items (stop_verified=%s)", async stop_verified => {
  const { element, call } = fixture();
  call.mockResolvedValueOnce({
    id: "t", title: "检查", description: "", items: [{ id: "i", title: "验收互联", self_completed: false }],
    dispatches: [{ id: "old", item_id: "i", round: 3, target_session_id: "target", active: false,
      delivery: "delivered", feedback: "superseded", stop_verified },
      { id: "new", item_id: "i", round: 4, target_session_id: "", active: true, automatic: true,
        attempt: 2, issue: "暂无可用会话", delivery: "queued", feedback: "none" }],
  });
  render(element({ kind: "task", id: "t" }));
  const item = await screen.findByRole("button", { name: "验收互联" });
  expect(item.getAttribute("aria-expanded")).toBe("false");
  const notice = screen.queryByText(/请核实原执行已停止后再改派/);
  expect(Boolean(notice)).toBe(!stop_verified);
  expect(notice?.closest("[hidden]")).toBeFalsy();
  fireEvent.click(item);
  const latest = screen.getByRole("button", {name:/第 4 轮，自动分配中/, expanded:false});
  expect(screen.getByText("异常 · 暂无可用会话").closest("[hidden]")).toBeNull();
  fireEvent.click(latest);
  screen.getByText(/自动分配中.*第 2 次尝试/);
  const state = stop_verified ? "已核实停止" : "须核实原执行已停止";
  fireEvent.click(screen.getByRole("button", {name:/第 3 轮.*执行详情/}));
  screen.getByText("已投递 · 已失效 · " + state);
  screen.getByText("会话 target");
  expect(call.mock.calls.some(([path]) => path.includes("/mailbox"))).toBe(false);
});
