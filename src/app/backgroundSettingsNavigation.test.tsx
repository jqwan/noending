import { StrictMode } from "react";
import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { listen } from "@tauri-apps/api/event";
import { api } from "../api";
import { clearReadResources } from "../hooks/readResource";
import AppShell from "./AppShell";

vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn() }));
vi.mock("@tauri-apps/api/window", () => ({
  getCurrentWindow: () => ({ onFocusChanged: async () => () => {} }),
}));
vi.mock("../api", () => ({ api: {
  takeBackgroundSettingsRequest: vi.fn().mockResolvedValue(false),
  backgroundStatus: vi.fn().mockResolvedValue({ ready: true, terminals: 0, version: "1", pid: 12 }),
  backgroundRestart: vi.fn(), backgroundQuit: vi.fn(),
  backgroundSetKeepRunning: vi.fn(), backgroundSetStartOnLogin: vi.fn(),
  getExtractionSettings: vi.fn().mockResolvedValue({ tool: "none" }),
  getWorkspaceSettings: vi.fn().mockResolvedValue({ noending_home: "/tmp/workspace", db_path: "/tmp/workspace/db" }),
} }));
vi.mock("../layout/Sidebar", () => ({ default: () => null }));
vi.mock("../features/sessions/NewSessionView", () => ({ default: () => <p>新建页</p> }));
vi.mock("../features/settings/ContextSettings", () => ({ default: () => <input aria-label="摘要设置草稿" /> }));
vi.mock("../features/settings/RemoteSettings", () => ({ default: () => null }));

function nativeRequest() {
  const event = "background-settings-requested";
  const handler = vi.mocked(listen).mock.calls.filter(([name]) => name === event).pop()![1];
  return () => handler({ event, id: 1, payload: null });
}

afterEach(() => {
  cleanup();
  clearReadResources();
  vi.clearAllMocks();
});

it("consumes the native request after subscribing and refocuses settings without replaying actions or resetting drafts", async () => {
  let subscribed!: () => void;
  const ready = new Promise<void>(resolve => { subscribed = resolve; });
  const stop = vi.fn();
  vi.mocked(listen).mockImplementation(async name => {
    if (name !== "background-settings-requested") return () => {};
    await ready;
    return stop;
  });
  const take = vi.mocked(api.takeBackgroundSettingsRequest);
  take.mockResolvedValueOnce(true);
  const view = render(<StrictMode><AppShell /></StrictMode>);
  const notify = nativeRequest();
  expect(take).not.toHaveBeenCalled();
  await act(async () => { subscribed(); });
  const card = await screen.findByRole("region", { name: "后台运行" });
  expect(take).toHaveBeenCalledTimes(1);
  expect(document.activeElement).toBe(card);

  const draft = screen.getByRole("textbox", { name: "摘要设置草稿" });
  const scroll = vi.fn();
  card.scrollIntoView = scroll;
  fireEvent.change(draft, { target: { value: "未保存" } });
  draft.focus();
  await act(async () => { notify(); });
  expect(take).toHaveBeenCalledTimes(2);
  expect(document.activeElement).toBe(draft);
  expect(scroll).not.toHaveBeenCalled();

  take.mockResolvedValueOnce(true);
  await act(async () => { notify(); });
  expect(take).toHaveBeenCalledTimes(3);
  expect(document.activeElement).toBe(card);
  expect(scroll).toHaveBeenCalledTimes(1);
  expect(screen.getByDisplayValue("未保存")).toBe(draft);
  expect(screen.queryByRole("dialog")).toBeNull();

  fireEvent.click(screen.getByRole("button", { name: "返回上一页" }));
  await waitFor(() => expect(screen.queryByRole("region", { name: "后台运行" })).toBeNull());
  expect(screen.getByText("新建页")).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: "前进到下一页" }));
  const returned = await screen.findByRole("region", { name: "后台运行" });
  expect(document.activeElement).not.toBe(returned);
  expect(take).toHaveBeenCalledTimes(3);
  expect(api.backgroundQuit).not.toHaveBeenCalled();
  expect(api.backgroundRestart).not.toHaveBeenCalled();
  expect(api.backgroundSetKeepRunning).not.toHaveBeenCalled();
  expect(api.backgroundSetStartOnLogin).not.toHaveBeenCalled();
  view.unmount();
  await act(async () => { notify(); });
  expect(take).toHaveBeenCalledTimes(3);
  expect(stop).toHaveBeenCalledTimes(2);
});

it("leaves a normal launch alone until an event has a pending native request", async () => {
  vi.mocked(listen).mockResolvedValue(() => {});
  const take = vi.mocked(api.takeBackgroundSettingsRequest);
  render(<AppShell />);
  await waitFor(() => expect(take).toHaveBeenCalledTimes(1));
  const notify = nativeRequest();
  await act(async () => { notify(); });
  expect(take).toHaveBeenCalledTimes(2);
  expect(screen.getByText("新建页").closest("[hidden]")).toBeNull();
  expect(screen.queryByRole("region", { name: "后台运行" })).toBeNull();
  take.mockResolvedValueOnce(true);
  await act(async () => { notify(); });
  const card = await screen.findByRole("region", { name: "后台运行" });
  expect(document.activeElement).toBe(card);
  expect(take).toHaveBeenCalledTimes(3);
});
