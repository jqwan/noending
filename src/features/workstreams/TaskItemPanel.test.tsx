import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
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
  history.getByText("指令与投递记录");
  history.getByText("核实断线后的状态");
  history.getByText("已确认查收");
  fireEvent.click(history.getByRole("button", { name: "复制来源会话" }));
  await history.findByRole("button", { name: "已复制" });
  expect(copy).toHaveBeenLastCalledWith("former-lead");
  fireEvent.click(history.getByRole("button", { name: "复制完整原信 ID original" }));
  await history.findByText("已复制");
  expect(copy).toHaveBeenLastCalledWith("original-letter");
});
