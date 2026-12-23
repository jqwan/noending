import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import * as clipboard from "../../components/clipboard";
import { viewState } from "../../hooks/useViewState";
import TaskItemPanel from "./TaskItemPanel";
import type { Dispatch, FlowItem, Overview } from "./taskSpace";

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  viewState.clear();
  localStorage.clear();
});

it("keeps the latest on-time reply separate from late and earlier replies and exposes full source IDs", async () => {
  const copy = vi.spyOn(clipboard, "copyToClipboard").mockResolvedValue(true);
  const created_at = "2026-12-22T10:00:00Z";
  const item: FlowItem = {
    id: "one", revision: 3, status: "active", blocked: true, title: "验证同步", description: "覆盖断线重连", conclusion: "",
  };
  const round: Dispatch = {
    id: "round-id", item_id: item.id, round: 2, active: true, delivery: "delivered", feedback: "replied",
    sender_session_id: "former-lead", target_session_id: "executor-1234", message_id: "original-letter",
    instruction: "核实断线后的状态", proof: "已确认查收", created_at,
    replies: [
      { message_id: "early", late: false, created_at, body: "开始验证" },
      { message_id: "blocked-letter", feedback: "blocked", late: false, created_at, body: "设备离线" },
      { message_id: "late", feedback: "review", late: true, created_at, body: "补充记录" },
    ],
  };
  const task: Overview = {
    id: "task", title: "同步", description: "", version: 3, visibility: "normal", created_at, updated_at: created_at,
    last_activity_at: null, lead_session_id: "current-lead", projects: [], priority: "normal", status: "active",
    can_manage: true, dispatches: [round], activities: [], items: [item],
  };
  render(<TaskItemPanel task={task} item={item} rounds={[round]} navigate={vi.fn()} act={vi.fn()} />);

  const latest = within(screen.getByRole("region", { name: "最新回信" }));
  latest.getByText("设备离线");
  latest.getByText(/第 2 轮.*受阻/);
  expect(screen.queryByRole("group", { name: "事项操作" })).toBeNull();
  fireEvent.click(latest.getByRole("button", { name: "最新回信", expanded: true }));
  expect(latest.getByRole("button", { name: "最新回信", expanded: false })).toBeTruthy();
  fireEvent.click(latest.getByRole("button", { name: "复制完整回信 ID blocked-" }));
  await latest.findByText("已复制");
  expect(copy).toHaveBeenLastCalledWith("blocked-letter");

  const history = within(screen.getByRole("region", { name: "执行轮次" }));
  expect(history.queryByText("设备离线")).toBeNull();
  const button = history.getByRole("button",{name:/第 2 轮，受阻，执行详情/,expanded:false});
  expect(history.queryByRole("button",{name:"复制来源会话"})).toBeNull();
  fireEvent.click(button);
  fireEvent.click(history.getByText(/迟到回复/));
  history.getByText("补充记录");
  expect(history.queryByText("核实断线后的状态")).toBeNull();
  fireEvent.click(history.getByRole("button", { name: "完整工作指令", expanded: false }));
  history.getByText("核实断线后的状态");
  fireEvent.click(history.getByRole("button", { name: "投递记录", expanded: false }));
  expect(history.queryByText("已确认查收")).toBeNull();
  fireEvent.click(history.getByRole("button", { name: "复制来源会话" }));
  await history.findByRole("button", { name: "已复制" });
  expect(copy).toHaveBeenLastCalledWith("former-lead");
  fireEvent.click(history.getByRole("button", { name: "复制原信 ID" }));
  await waitFor(() => expect(copy).toHaveBeenLastCalledWith("original-letter"));
});

it("previews the last on-time result and the exact supplement while retaining both originals", () => {
  const created_at = "2026-12-24T01:01:02";
  const id = "500db121-25c5-42b2-9d32-24f5e8cb02c6";
  const item: FlowItem = {
    id: "one", revision: 1, title: "核对原信", description: "检查状态\r\n\r\n本轮补充要求\r\n保留原记录",
    status: "completed", blocked: false, conclusion: "",
  };
  const task: Overview = {
    id: "t", title: "验收", description: "", version: 3, visibility: "normal", created_at, updated_at: created_at,
    last_activity_at: null, lead_session_id: "lead", projects: [], priority: "normal", status: "completed",
    can_manage: true, dispatches: [], activities: [], items: [item],
  };
  const instruction = [
    "【NoEnding 工作指令】第 2 轮", "任务 验收（t）", "事项 核对原信（one）", "",
    "工作要求", "检查状态", "", "本轮补充要求", "保留原记录", "", "本轮补充要求", "仅回复本轮原信",
  ].join("\n");
  const d: Dispatch = {
    id: "dispatch", round: 2, item_id: item.id, sender_session_id: "lead", target_session_id: "exec", instruction,
    approved: true, active: false, stop_verified: true, feedback: "ended", delivery: "delivered", proof: "已投递",
    created_at, confirmed_at: "2026-12-24T01:01:04", accepted_at: "2026-12-25T01:01:09",
    replies: [
      { message_id: "a", feedback: "review", late: false, body: "已核对 " + id, created_at },
      { message_id: "b", late: true, body: "迟到的消息", created_at },
    ],
  };
  const view = (title: string, selected = item) =>
    <TaskItemPanel task={{ ...task, title }} item={selected} rounds={[d]} navigate={vi.fn()} />;
  const ui = render(view(task.title));
  fireEvent.click(screen.getByRole("button", { name: /第 2 轮.*执行详情/ }));
  const outcome = within(screen.getByRole("region", { name: "完成结果" }));
  outcome.getByText("来自第 2 轮 · 验收通过");
  expect(within(screen.getByRole("region", { name: "执行轮次" })).queryByTitle(id)).toBeNull();
  screen.getByText("仅回复本轮原信");
  expect(screen.queryByText("迟到的消息")).toBeNull();
  expect(screen.getByTitle(id).textContent).toBe(id.slice(0, 8));
  fireEvent.click(screen.getByRole("button", { name: "展开完整回信" }));
  screen.getByText("已核对 " + id);
  fireEvent.click(screen.getByRole("button", { name: "收起回信" }));
  expect(screen.queryByText("已核对 " + id)).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "投递记录" }));
  screen.getByText("01:01:04");
  screen.getByText("2026-12-25 01:01:09");
  ui.rerender(view("重新命名"));
  expect(screen.queryByText("本轮补充要求")).toBeNull();
  const full = screen.getByRole("button", { name: "完整工作指令", expanded: false });
  fireEvent.click(full);
  expect(document.getElementById(full.getAttribute("aria-controls")!)?.textContent).toBe(instruction);
  ui.rerender(view(task.title, { ...item, status: "active" }));
  expect(screen.queryByRole("region", { name: "完成结果" })).toBeNull();
  ui.rerender(view(task.title, { ...item, conclusion: "自行核对通过", description: "" }));
  const self = within(screen.getByRole("region", { name: "完成结果" }));
  self.getByText("自行核对通过");
  expect(self.queryByTitle(id)).toBeNull();
});
