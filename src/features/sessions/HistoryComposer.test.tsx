import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { api } from "../../api";
import { viewState } from "../../hooks/useViewState";
import type { Session } from "../../types";
import HistoryComposer from "./HistoryComposer";
import { useSessionTerminals } from "./useSessionTerminals";

vi.mock("../../api", () => ({ api: { getToolRuntimeSettings: async () => null, historySendMessage: vi.fn(), terminalSendMessage: vi.fn(), launchEmbeddedResume: vi.fn(), chatCacheImage: vi.fn() } }));
vi.mock("./useSessionTerminals", () => ({ useSessionTerminals: vi.fn() }));
vi.mock("./useTerminalResumeStates", () => ({ useTerminalResumeStates: () => ({ self: { available: true, reason: null } }) }));

const session = { id: "self", agent: "codex", archived_at: null } as Session;
beforeEach(() => {
  cleanup(); vi.resetAllMocks(); viewState.clear(); localStorage.clear();
  vi.mocked(useSessionTerminals).mockReturnValue({ terminals: [], loading: false, failed: false });
  vi.mocked(api.historySendMessage).mockResolvedValue("started-terminal");
});
afterEach(cleanup);

it("sends a stopped history chat by background resume once and reports success", async () => {
  const onSubmitted = vi.fn();
  const event = vi.fn();
  window.addEventListener("noending:terminals", event);
  render(<HistoryComposer onChoose={vi.fn()} session={session} onSubmitted={onSubmitted} />);
  const input = screen.getByRole("textbox", { name: "发送消息" });
  fireEvent.change(input, { target: { value: "继续刚才的话题" } });
  expect(fireEvent.keyDown(input, { key: "Enter", isComposing: true })).toBe(true);
  expect(fireEvent.keyDown(input, { key: "Enter", shiftKey: true })).toBe(true);
  expect(api.historySendMessage).not.toHaveBeenCalled();
  expect(fireEvent.keyDown(input, { key: "Enter" })).toBe(false);
  await waitFor(() => expect(onSubmitted).toHaveBeenCalledWith("继续刚才的话题"));
  expect(api.historySendMessage).toHaveBeenCalledTimes(1);
  expect(api.historySendMessage).toHaveBeenCalledWith("self", "继续刚才的话题");
  expect(api.terminalSendMessage).not.toHaveBeenCalled();
  expect(event).toHaveBeenCalledTimes(1);
  expect(input).toHaveProperty("value", "");
  window.removeEventListener("noending:terminals", event);
});

it("keeps a stopped chat draft when resume fails", async () => {
  vi.mocked(api.historySendMessage).mockRejectedValueOnce("工作目录未信任");
  const onSubmitted = vi.fn();
  const choice = { model: "selected-model", provider: null, effort: null };
  render(<HistoryComposer onChoose={vi.fn()} session={session} choice={choice} onSubmitted={onSubmitted} />);
  const input = screen.getByRole("textbox", { name: "发送消息" });
  fireEvent.change(input, { target: { value: "稍后重试" } });
  fireEvent.click(screen.getByRole("button", { name: "发送" }));
  await screen.findByText("工作目录未信任");
  expect(api.historySendMessage).toHaveBeenCalledWith("self", "稍后重试", choice);
  expect(input).toHaveProperty("value", "稍后重试");
  expect(onSubmitted).not.toHaveBeenCalled();
});

it("locks a pending stopped-session send against a second submission", async () => {
  let accept!: (terminalId: string) => void;
  vi.mocked(api.historySendMessage).mockImplementationOnce(() => new Promise(resolve => { accept = resolve; }));
  render(<HistoryComposer onChoose={vi.fn()} session={session} />);
  const input = screen.getByRole("textbox", { name: "发送消息" });
  fireEvent.change(input, { target: { value: "只发一次" } });
  fireEvent.click(screen.getByRole("button", { name: "发送" }));
  expect(screen.getByRole("button", { name: "发送" })).toHaveProperty("disabled", true);
  fireEvent.keyDown(input, { key: "Enter" });
  expect(api.historySendMessage).toHaveBeenCalledTimes(1);
  await act(async () => accept("started-terminal"));
  expect(input).toHaveProperty("value", "");
});

it("pastes a draft image without launching a terminal until send", async () => {
  vi.mocked(api.chatCacheImage).mockResolvedValue("/cached/image.png");
  render(<HistoryComposer onChoose={vi.fn()} session={session} />);
  const input = screen.getByRole("textbox", { name: "发送消息" });
  const file = new File(["image"], "image.png", { type: "image/png" });
  fireEvent.paste(input, { clipboardData: { files: [file] } });
  await screen.findByRole("button", { name: "预览图片 image.png" });
  expect(input).toHaveProperty("value", "");
  expect(api.launchEmbeddedResume).not.toHaveBeenCalled();
  expect(api.chatCacheImage).toHaveBeenCalledWith("self", { mime: "image/png", data_base64: "aW1hZ2U=" });
  expect(api.historySendMessage).not.toHaveBeenCalled();
  fireEvent.keyDown(input, { key: "Enter" });
  await waitFor(() => expect(screen.queryByRole("button", { name: "预览图片 image.png" })).toBeNull());
  expect(api.historySendMessage).toHaveBeenCalledWith("self", "/cached/image.png");
});

it("omits the idle auto-resume explanation and only shows transient or one-time status", async () => {
  const { rerender } = render(<HistoryComposer onChoose={vi.fn()} session={session} />);
  expect(screen.queryByText("发送时自动接续原会话")).toBeNull();
  expect(screen.queryByRole("status")).toBeNull();

  const choice = { model: "selected-model", provider: null, effort: null };
  rerender(<HistoryComposer onChoose={vi.fn()} session={session} choice={choice} />);
  expect(screen.getByRole("status").textContent).toBe("仅本次续接");

  let accept!: (terminalId: string) => void;
  vi.mocked(api.historySendMessage).mockImplementationOnce(() => new Promise(resolve => { accept = resolve; }));
  const input = screen.getByRole("textbox", { name: "发送消息" });
  fireEvent.change(input, { target: { value: "发送中状态" } });
  fireEvent.click(screen.getByRole("button", { name: "发送" }));
  const status = screen.getByRole("status");
  expect(status.textContent).toBe("正在接续并发送…");
  expect(status.getAttribute("aria-busy")).toBe("true");
  await act(async () => accept("started-terminal"));
});
