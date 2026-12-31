import { citePanelSelection } from "../workbench/references";
import { viewState } from "../../hooks/useViewState";
import { TerminalMessageComposer } from "./TerminalMailbox";
import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { invoke } from "@tauri-apps/api/core";
import { api } from "../../api";
import type { TerminalNotifications, TerminalSummary } from "../../types";
import ChatQueue, { useChatQueue } from "./ChatQueue";

const events = vi.hoisted(() => new Map<string, () => void>());
vi.mock("@tauri-apps/api/event", () => ({ listen: async (name: string, listener: () => void) => {
  events.set(name, listener);
  return () => events.delete(name);
} }));
vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));
vi.mock("../../api", () => ({ api: { terminalSendMessage: vi.fn(), listScheduleTemplates: vi.fn() } }));

const binding = { session_id: "a", terminal_id: "t", identity_revision: 2 };
const notification: TerminalNotifications = { ...binding, managed: true, waiting: false, draft_revision: null,
  writing: false, revision: 0, input_revision: 0, error: null };
const entry = { ...binding, body: "改下文案", phase: "queued", id: "q", revision: 5 };
const terminal: TerminalSummary = { ...binding, live: true, activity: { state: "working", revision: 8, unread: false },
  created_at: "", agent: "codex", cwd: "/", exit_code: null, session_title: null };
const echo = vi.fn();
function Bar() {
  const { submit } = useChatQueue("a", "t", notification);
  return <button onClick={async () => { if (!await submit("改下文案", "queue")) echo("改下文案"); }}>提交</button>;
}
function open(t = terminal) {
  return render(<ChatQueue key={t.session_id} sessionId={t.session_id!} terminal={t} onSubmitted={echo}><Bar /></ChatQueue>);
}
const click = (name: string) => fireEvent.click(screen.getByRole("button", { name }));
beforeEach(() => {
  vi.resetAllMocks();
  viewState.clear();
  localStorage.clear();
  events.clear();
  vi.stubGlobal("__TAURI_INTERNALS__", {});
  vi.mocked(invoke).mockResolvedValue([]);
});
afterEach(() => { cleanup(); vi.unstubAllGlobals(); });

it("queues while working and atomically holds the entry before editing and resuming", async () => {
  open();
  await waitFor(() => expect(invoke).toHaveBeenCalledWith("chat_queue", { sessionId: "a", request: { action: "list" } }));
  vi.mocked(invoke).mockResolvedValueOnce([entry]);
  click("提交");
  await screen.findByText("改下文案");
  expect(invoke).toHaveBeenLastCalledWith("chat_queue", { sessionId: "a",
    request: { action: "enqueue", terminal_id: "t", identity_revision: 2, body: entry.body } });
  expect(echo).not.toHaveBeenCalled();
  expect(api.terminalSendMessage).not.toHaveBeenCalled();
  vi.mocked(invoke).mockResolvedValueOnce([{ ...entry, phase: "held", revision: 6 }]);
  click("编辑待发消息");
  const field = await screen.findByLabelText("待发内容");
  expect(invoke).toHaveBeenLastCalledWith("chat_queue", { sessionId: "a",
    request: { action: "change", edit: "hold", id: "q", revision: 5 } });
  vi.mocked(invoke).mockResolvedValueOnce([{ ...entry, revision: 7, body: "只改标题" }]);
  vi.mocked(api.listScheduleTemplates).mockResolvedValue([{ id: "t", definition: { name: "精简", description: "只改标题", frequency: null } }]);
  fireEvent.change(field, { target: { value: "/精简" } });
  await screen.findByRole("option", { name: /精简/ });
  fireEvent.keyDown(field, { key: "Enter" });
  expect(field).toHaveProperty("value", "只改标题");
  click("保存并排队");
  await screen.findByText("只改标题");
  expect(invoke).toHaveBeenLastCalledWith("chat_queue", { sessionId: "a",
    request: { action: "change", edit: { replace: "只改标题" }, id: "q", revision: 6 } });
  click("立即插队");
  await waitFor(() => expect(echo).toHaveBeenCalledWith("只改标题"));
  expect(screen.queryByText("只改标题")).toBeNull();
});

it("restores only this session's queue, rejects stale edits and does not replay an uncertain write", async () => {
  vi.mocked(invoke).mockResolvedValueOnce([entry, { ...entry, session_id: "b", body: "别的会话" }]);
  open();
  await screen.findByText(entry.body);
  expect(screen.queryByText("别的会话")).toBeNull();
  vi.mocked(invoke).mockRejectedValueOnce(new Error("状态已变化")).mockResolvedValueOnce([{ ...entry, phase: "uncertain" }]);
  click("编辑待发消息");
  await screen.findByText(/发送结果未知/);
  expect(screen.queryByRole("dialog")).toBeNull();
  expect(screen.queryByLabelText("立即插队")).toBeNull();
  expect(screen.queryByLabelText("继续排队")).toBeNull();
  expect(echo).not.toHaveBeenCalled();
  click("移出队列");
  await waitFor(() => expect(screen.queryByLabelText("待发消息")).toBeNull());
  expect(api.terminalSendMessage).not.toHaveBeenCalled();
});

it("sends directly when idle unless an earlier message is still pending, and ignores an older list response", async () => {
  let settle!: (rows: unknown[]) => void;
  vi.mocked(invoke).mockImplementationOnce(() => new Promise(resolve => { settle = resolve; }));
  open({ ...terminal, activity: { state: "idle", revision: 9, unread: false } });
  await waitFor(() => expect(invoke).toHaveBeenCalledOnce());
  click("提交");
  await waitFor(() => expect(echo).toHaveBeenCalledWith(entry.body));
  expect(api.terminalSendMessage).toHaveBeenCalledOnce();
  vi.mocked(invoke).mockResolvedValueOnce([{ ...entry, phase: "held" }]);
  act(() => events.get("chat-queue-changed")!());
  await screen.findByText("已暂停");
  await act(async () => { settle([]); });
  expect(screen.getByText("已暂停")).toBeTruthy();
  click("提交");
  await waitFor(() => expect(invoke).toHaveBeenCalledTimes(3));
  expect(api.terminalSendMessage).toHaveBeenCalledOnce();
});

it("previews the instruction after a quote and passes the observed activity revision for an explicit resume", async () => {
  const row = { ...entry, phase: "held", body: "> 首段长引用\n> 第二段\n\n只复核结果" };
  vi.mocked(invoke).mockResolvedValueOnce([row]);
  open({ ...terminal, activity: { state: "interrupted", revision: 19, unread: false } });
  const preview = await screen.findByText("只复核结果");
  expect(preview.closest("button")?.getAttribute("title")).toBe(row.body);
  click("继续排队");
  await waitFor(() => expect(invoke).toHaveBeenLastCalledWith("chat_queue", { sessionId: "a",
    request: { action: "change", id: "q", revision: 5, edit: { resume: 19 } } }));
  expect(api.terminalSendMessage).not.toHaveBeenCalled();
});

it("排队写入固定提交时的工作台目标，切换面板不会重写待发消息", async () => {
  vi.unstubAllGlobals();
  const app = { id: "board", name: "图纸" };
  citePanelSelection("a", "old", app);
  const body = "> [图纸] old\n\n检查";
  vi.mocked(invoke).mockResolvedValueOnce([{...entry, body}]);
  render(<ChatQueue sessionId="a" terminal={terminal} onSubmitted={echo}>
    <TerminalMessageComposer live history terminalId="t" sessionId="a" notification={notification}
      refresh={async () => {}} onSubmitted={echo} />
  </ChatQueue>);
  fireEvent.change(screen.getByRole("textbox", {name:"发送消息"}), {target:{value:"检查"}});
  click("发送");
  act(() => citePanelSelection("a", "new", app));
  expect(await screen.findByText("检查")).toBeTruthy();
  expect(invoke).toHaveBeenCalledWith("chat_queue", {sessionId:"a",
    request:{action:"enqueue", terminal_id:"t", identity_revision:2, body}});
  expect(invoke).toHaveBeenCalledTimes(1);
  expect(echo).not.toHaveBeenCalled();
  expect(api.terminalSendMessage).not.toHaveBeenCalled();
});
