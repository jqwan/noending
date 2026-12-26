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

it("shows the instruction and all replies once in order and keeps source IDs in the delivery record", async () => {
  const copy = vi.spyOn(clipboard, "copyToClipboard").mockResolvedValue(true);
  const created_at = "2026-12-22T10:00:00Z";
  const item: FlowItem = {
    id: "one", revision: 3, status: "active", blocked: true, title: "验证同步", self_completed: false,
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

  expect(screen.queryByRole("group", { name: "事项操作" })).toBeNull();
  expect(screen.queryByRole("region", { name: /工作要求|最新回信|完成结果/ })).toBeNull();
  const history = within(screen.getByRole("region", { name: "执行轮次" }));
  history.getByRole("button", {name:/第 2 轮，受阻，执行详情/, expanded:true});
  history.getByText("求助");
  screen.getByText("已向负责会话求助");
  expect(screen.queryByText(/验收或打回/)).toBeNull();
  history.getByText("迟到回复");
  const messages = /^(核实断线后的状态|开始验证|设备离线|补充记录)$/;
  expect(screen.getAllByText(messages).map(el => el.textContent))
    .toEqual(["核实断线后的状态", "开始验证", "设备离线", "补充记录"]);
  expect(history.queryByRole("button",{name:"复制来源会话"})).toBeNull();
  fireEvent.click(history.getByRole("button", { name: "投递记录", expanded: false }));
  expect(history.queryByText("已确认查收")).toBeNull();
  fireEvent.click(history.getByRole("button", { name: "复制来源会话" }));
  await history.findByRole("button", { name: "已复制" });
  expect(copy).toHaveBeenLastCalledWith("former-lead");
  fireEvent.click(history.getByRole("button", { name: "复制原信 ID" }));
  await waitFor(() => expect(copy).toHaveBeenLastCalledWith("original-letter"));
  fireEvent.click(history.getByRole("button", { name: "复制第 2 封回信 ID" }));
  await waitFor(() => expect(copy).toHaveBeenLastCalledWith("blocked-letter"));
});

it("keeps legacy instructions and IDs intact across renaming, reopening and self-completion", () => {
  const created_at = "2026-12-24T01:01:02";
  const id = "500db121-25c5-42b2-9d32-24f5e8cb02c6";
  const item: FlowItem = {
    id: "one", revision: 1, title: "核对原信",
    status: "completed", blocked: false, self_completed: false,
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
  const history = within(screen.getByRole("region", { name: "执行轮次" }));
  history.getByRole("button", { name: /第 2 轮，验收通过/, expanded: true });
  const original = history.getByText(/【NoEnding 工作指令】/);
  expect(original.textContent).toBe(instruction);
  expect(screen.queryByText("仅回复本轮原信")).toBeNull();
  expect(screen.queryByRole("region", { name: "完成结果" })).toBeNull();
  expect(screen.queryByText("负责人自办")).toBeNull();
  history.getByText("已核对 " + id);
  history.getByText("送验");
  history.getByText("迟到的消息");
  fireEvent.click(history.getByRole("button", { name: "投递记录" }));
  history.getByText("01:01:04");
  history.getByText("2026-12-25 01:01:09");
  ui.rerender(view("重新命名", { ...item, status: "active" }));
  expect(history.getByText(/【NoEnding 工作指令】/).textContent).toBe(instruction);
  expect(screen.queryByText("负责人自办")).toBeNull();
  ui.rerender(view(task.title, { ...item, self_completed: true }));
  screen.getByText("负责人自办");
  history.getByText("已核对 " + id);
  expect(history.getByText(/【NoEnding 工作指令】/).textContent).toBe(instruction);
});

it("orders rounds and interleaves attached supplements, answers and verdicts by time", () => {
  const at = (minute: number) => `2026-12-26T10:${String(minute).padStart(2, "0")}:00Z`;
  const item: FlowItem = { id: "one", title: "往来", revision: 1, status: "active", blocked: false, self_completed: false };
  const old: Dispatch = {
    id: "old", item_id: item.id, round: 1, sender_session_id: "lead", target_session_id: "worker",
    active: false, delivery: "delivered", feedback: "ended", approved: false,
    created_at: at(0), instruction: "第一轮原信", message_id: "original", reviewed_at: at(5),
    supplements: [
      { message_id: "old-remote", body: null, created_at: at(3), answer_to: "help" },
      { message_id: "undated", body: "旧答复", created_at: null, answer_to: "help" },
      { message_id: "answer", body: "答复要求", created_at: at(3), answer_to: "help" },
      { message_id: "append", body: "补充要求", created_at: at(1) },
    ],
    replies: [
      { message_id: "submit", body: "交付证据", created_at: at(4), feedback: "review", late: false },
      { message_id: "help", body: "需要决定", created_at: at(2), feedback: "blocked", late: false },
      { message_id: "late", body: "迟到补充", created_at: at(7), late: true },
    ],
  };
  const next: Dispatch = { ...old, id: "next", message_id: "next-original", round: 2, instruction: "补做要求", approved: null,
    active: true, feedback: "none", created_at: at(6), reviewed_at: null, replies: [], supplements: [] };
  const task: Overview = { id: "task", title: "任务", description: "", version: 1, visibility: "normal", created_at: at(0), updated_at: at(7),
    last_activity_at: null, projects: [], priority: "normal", status: "active", can_manage: true, items: [item], dispatches: [next, old], activities: [] };
  render(<TaskItemPanel task={task} item={item} rounds={[next, old]} navigate={vi.fn()} focused={{ dispatchId: "old" }} />);
  const history = within(screen.getByRole("region", { name: "执行轮次" }));
  expect(history.getAllByRole("listitem").map(el => el.getAttribute("data-round"))).toEqual(["old", "next"]);
  const first = within(history.getAllByRole("listitem")[0]);
  expect(first.getAllByText(/^(第一轮原信|补充要求|需要决定|旧答复|答复要求|交付证据|迟到补充)$/).map(el => el.textContent))
    .toEqual(["第一轮原信", "补充要求", "需要决定", "旧答复", "答复要求", "交付证据", "迟到补充"]);
  expect(first.getAllByText("负责人答复")).toHaveLength(3);
  first.getByText("答复正文未保留");
  first.getByText("时间未记录");
  expect(first.getByText("打回补做").compareDocumentPosition(first.getByText("迟到补充")) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
  fireEvent.click(history.getByRole("button", { name: /第 2 轮.*执行详情/ }));
  history.getByText("补做要求");
});
