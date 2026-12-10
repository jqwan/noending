import { act, fireEvent, render, screen } from "@testing-library/react";
import { Channel } from "@tauri-apps/api/core";
import { clearMocks, mockIPC, mockWindows } from "@tauri-apps/api/mocks";
import { afterEach, expect, it, vi } from "vitest";
import { openDesktopSession } from "../../app/desktopRestart";
import DesktopRestartDialog from "./DesktopRestartDialog";

afterEach(clearMocks);

it.each([
  ["直接打开", "continue"], ["重启并授权", "restart"], ["关闭弹窗", "cancel"],
  ["取消", "cancel"], ["Escape", "cancel"],
])("%s answers only the pending restart request", async (button, expected) => {
  mockWindows("main");
  const answer = vi.fn();
  let complete!: () => void;
  mockIPC(async (command, args) => {
    if (command === "continue_session_desktop") {
      const { onRestartPrompt } = args as { onRestartPrompt: Channel<{ event: string; appName: string }> };
      onRestartPrompt.onmessage({ event: "desktop-restart-test", appName: "ChatGPT" });
      await new Promise<void>(resolve => { complete = resolve; });
    } else if (command === "plugin:event|emit_to") {
      answer(args);
      complete();
    }
  });
  render(<DesktopRestartDialog />);
  let opened!: Promise<unknown>;
  act(() => { opened = openDesktopSession("test-session"); });
  expect(document.activeElement).toBe(screen.getByRole("button", { name: "直接打开" }));
  await act(async () => {
    if (button === "Escape") fireEvent.keyDown(document, { key: "Escape" });
    else fireEvent.click(screen.getByRole("button", { name: button }));
    await opened;
  });
  expect(answer).toHaveBeenCalledTimes(1);
  expect(answer).toHaveBeenCalledWith({
    event: "desktop-restart-test", target: { kind: "WebviewWindow", label: "main" }, payload: expected,
  });
  expect(screen.queryByRole("dialog")).toBeNull();
});
