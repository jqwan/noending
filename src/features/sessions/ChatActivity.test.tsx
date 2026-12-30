import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { beforeEach, afterEach, expect, it, vi } from "vitest";
import { api } from "../../api";
import type { TerminalSummary, TerminalNotifications } from "../../types";
import { ChatActivity, useChatSync } from "./ChatActivity";
import ChatPreview from "./ChatPreview";

const events = vi.hoisted(() => new Set<(input: { payload: unknown }) => void>());
vi.mock("@tauri-apps/api/event", () => ({ listen: async (name: string, callback: (input: { payload: unknown }) => void) => {
  if (name === "terminal-chat-preview") events.add(callback);
  return () => events.delete(callback);
} }));
vi.mock("../../api", () => ({ api: { terminalInterruptTurn: vi.fn(), refreshSession: vi.fn(), terminalReconnect: vi.fn(), getToolRuntimeSettings: vi.fn(), refreshToolRuntimeOptions: vi.fn() } }));
const binding = { session_id: "a", terminal_id: "pty", identity_revision: 5 };
const terminal: TerminalSummary = {
  ...binding, agent: "pi", live: true, created_at: "2026-01-01", session_title: null, cwd: "/", exit_code: null,
  activity: { state: "working", revision: 4, unread: false, can_interrupt: true,
    progress: { kind: "tool", label: "正在调用工具", detail: "read" },
    runtime: { context_tokens: 30000, context_window: 120000, model: "demo-model", compacted: true } },
};
beforeEach(() => { vi.resetAllMocks(); events.clear(); });
afterEach(() => { cleanup(); vi.useRealTimers(); });

it("renders only the current authenticated turn's ordered ephemeral preview, with no transcript duplicate", async () => {
  const onGrowth = vi.fn();
  const fixture = (t: TerminalSummary, text?: string) => <ChatPreview terminal={t} sessionId="a"
    onGrowth={onGrowth} tail={text ? { content: text, role: "assistant" } : undefined} show />;
  const ui = render(fixture(terminal));
  const frame = (sequence: number, text: string, extra = {}) => act(() => events.forEach(fn =>
    fn({ payload: { ...binding, activity_revision: 4, sequence, text, ...extra } })));
  frame(3, "第一段");
  expect(screen.getByText("第一段")).toBeTruthy();
  frame(2, "乱序");
  frame(4, "其他窗口", { session_id: "b" });
  frame(5, "旧终端", { terminal_id: "other" });
  frame(6, "旧绑定", { identity_revision: 4 });
  frame(7, "旧轮次", { activity_revision: 3 });
  expect(screen.getByText("第一段")).toBeTruthy();
  expect(onGrowth).toHaveBeenCalledOnce();
  frame(8, "**新内容**");
  expect(screen.getByText("新内容").tagName).toEqual("STRONG");
  ui.rerender(fixture(terminal, " **新内容**\n"));
  expect(screen.queryByText("新内容")).toBeNull();
  ui.rerender(fixture({ ...terminal, activity: { ...terminal.activity!, revision: 5 } }));
  expect(screen.queryByText("新内容")).toBeNull();
  frame(1, "下一轮", { activity_revision: 5 });
  expect(screen.getByText("下一轮")).toBeTruthy();
  frame(2, "", { activity_revision: 5 });
  expect(screen.queryByText("下一轮")).toBeNull();
  ui.unmount();
  await waitFor(() => expect(events.size).toBe(0));
});

it("shows an idle selection without a reply and keeps the ongoing turn separate when the provider changes", () => {
  const selection = { model: "demo-model", provider: "new" };
  const fixture = (activity: TerminalSummary["activity"]) => <ChatActivity
    terminal={{ ...terminal, activity }} since={null} open={() => {}} />;
  const ui = render(fixture({ state: "idle", revision: 1, unread: false, selection }));
  expect(screen.getByText("demo-model")).toBeTruthy();
  ui.rerender(fixture({ ...terminal.activity!, selection, runtime: { ...terminal.activity!.runtime, provider: "old" } }));
  fireEvent.click(screen.getByLabelText("查看模型与上下文"));
  expect(screen.getByText("当前选用")).toBeTruthy();
  expect(screen.getByText("new")).toBeTruthy();
  expect(screen.getByText("本轮模型")).toBeTruthy();
  expect(screen.getByText("old / demo-model")).toBeTruthy();
  expect(screen.queryByText("25%")).toBeNull();
});

it("presents tool and context provenance, stops only the matching turn once, and goes to the terminal for confirmation", () => {
  const open = vi.fn();
  const ui = render(<ChatActivity terminal={terminal} since={null} open={open} />);
  expect(screen.getByRole("status").textContent).toContain("正在调用工具 · read");
  expect(screen.getByText("25%")).toBeTruthy();
  fireEvent.click(screen.getByLabelText("查看模型与上下文"));
  expect(screen.getByText("约 30,000 / 120,000 tokens")).toBeTruthy();
  expect(screen.getByText("已压缩上下文")).toBeTruthy();
  fireEvent.click(screen.getByLabelText("停止本轮"));
  fireEvent.click(screen.getByLabelText("已请求停止"));
  expect(api.terminalInterruptTurn).toHaveBeenCalledOnce();
  expect(api.terminalInterruptTurn).toHaveBeenCalledWith("pty", "a", 5, 4);
  ui.rerender(<ChatActivity terminal={terminal} since={null} open={open} waiting />);
  expect(screen.queryByLabelText("停止本轮")).toBeNull();
  fireEvent.click(screen.getByLabelText("前往终端"));
  expect(open).toHaveBeenCalledOnce();
  ui.rerender(<ChatActivity terminal={{ ...terminal, activity: { ...terminal.activity!, revision: 6 } }} since={null} open={open} />);
  fireEvent.click(screen.getByLabelText("停止本轮"));
  expect(api.terminalInterruptTurn).toHaveBeenLastCalledWith("pty", "a", 5, 6);
});

it("does not invent context data, stop or confirmation actions when only liveness is known", () => {
  render(<ChatActivity terminal={{ ...terminal, activity: undefined }} since={null} open={() => {}} />);
  expect(screen.getByText(/状态未知/)).toBeTruthy();
  expect(screen.queryByLabelText("停止本轮")).toBeNull();
  expect(screen.queryByLabelText("查看模型与上下文")).toBeNull();
  expect(screen.queryByLabelText("前往终端")).toBeNull();
});

it("renews the listener for active conversations, backs off while hidden and does a final flush after stop", async () => {
  vi.useFakeTimers();
  const hidden = vi.spyOn(document, "hidden", "get").mockReturnValue(false);
  vi.mocked(api.refreshSession).mockResolvedValueOnce({ queued: false, watching: false })
    .mockResolvedValue({ queued: false, watching: true });
  function View({ working }: { working: boolean }) {
    useChatSync("a", working ? "working" : "completed", working ? 1 : 2);
    return null;
  }
  const ui = render(<View working />);
  await vi.advanceTimersByTimeAsync(1);
  expect(api.refreshSession).toHaveBeenCalledWith("a", true);
  await vi.advanceTimersByTimeAsync(2200);
  expect(api.refreshSession).toHaveBeenCalledTimes(2);
  await vi.advanceTimersByTimeAsync(8490);
  expect(api.refreshSession).toHaveBeenCalledTimes(2);
  await vi.advanceTimersByTimeAsync(10);
  expect(api.refreshSession).toHaveBeenCalledTimes(3);
  hidden.mockReturnValue(true);
  document.dispatchEvent(new Event("visibilitychange"));
  await vi.advanceTimersByTimeAsync(15000);
  expect(api.refreshSession).toHaveBeenCalledTimes(3);
  hidden.mockReturnValue(false);
  ui.rerender(<View working={false} />);
  await vi.advanceTimersByTimeAsync(10000);
  expect(api.refreshSession).toHaveBeenCalledTimes(4);
  hidden.mockRestore();
});

it("switches only an explicitly confirmed, unchanged idle binding with one-off settings", async () => {
  const idle: TerminalSummary = { ...terminal, activity: { state: "idle", revision: 9, unread: false } };
  const notification: TerminalNotifications = { ...binding, managed: true, input_revision: 11, revision: 13,
    draft_revision: null, waiting: false, writing: false, error: null };
  const discovery = { model_source: "dynamic" as const, effort_levels: [], warnings: [],
    capabilities: { model: "discoverable" as const, provider: "discoverable" as const, effort: "unsupported" as const },
    models: [{ id: "model-A", display_name: "会话模型 A", provider: "mock", supported_efforts: [] }] };
  vi.mocked(api.getToolRuntimeSettings).mockResolvedValue({ ...discovery, agent: "pi", detected: true,
    overrides: { model: null, provider: null, effort: null }, version: "1", executable: "/mock" });
  vi.mocked(api.refreshToolRuntimeOptions).mockResolvedValue(discovery);
  vi.mocked(api.terminalReconnect).mockRejectedValueOnce(new Error("终端已有待发消息"));
  const fixture = (changed = false) => <ChatActivity terminal={idle} since={null} open={() => {}}
    notification={changed ? { ...notification, draft_revision: 12 } : notification} />;
  const ui = render(fixture());
  const choose = async () => {
    fireEvent.click(screen.getByText("切换模型"));
    const entry = screen.getByRole("button", { name: "模型与推理设置" });
    await waitFor(() => expect(entry).toHaveProperty("disabled", false));
    fireEvent.click(entry);
    fireEvent.click(await screen.findByText("模型"));
    fireEvent.click(await screen.findByText("会话模型 A"));
    fireEvent.mouseDown(screen.getByRole("heading", { name: "切换模型与推理设置" }));
    return screen.getByText("重启并应用");
  };
  await choose();
  fireEvent.click(screen.getByText("取消"));
  expect(api.terminalReconnect).not.toHaveBeenCalled();
  const restart = await choose();
  ui.rerender(fixture(true));
  expect(restart).toHaveProperty("disabled", true);
  fireEvent.click(screen.getByText("取消"));
  expect(api.terminalReconnect).not.toHaveBeenCalled();
  ui.rerender(fixture());
  const apply = await choose();
  fireEvent.click(apply);
  fireEvent.click(apply);
  await screen.findByText(/终端已有待发消息/);
  expect(api.terminalReconnect).toHaveBeenCalledOnce();
  expect(api.terminalReconnect).toHaveBeenCalledWith("pty", "a", { model: "model-A", provider: "mock", effort: null },
    { identity_revision: 5, activity_revision: 9, input_revision: 11 });
});
