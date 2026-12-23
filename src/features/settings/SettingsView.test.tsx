import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { viewState } from "../../hooks/useViewState";
import { clearReadResources } from "../../hooks/readResource";
import SettingsView from "./SettingsView";
import { api } from "../../api";
import { EVT_TERMINALS } from "../../app/routes";

vi.mock("../../api", () => ({
  api: {
    backgroundStatus: vi.fn(),
    backgroundRestart: vi.fn().mockResolvedValue(undefined),
    backgroundSetKeepRunning: vi.fn().mockResolvedValue(undefined),
    backgroundSetStartOnLogin: vi.fn().mockResolvedValue(undefined),
    backgroundApproveUpgrade: vi.fn().mockResolvedValue(undefined),
    backgroundRetryRecovery: vi.fn().mockResolvedValue(undefined),
    backgroundQuit: vi.fn().mockResolvedValue(undefined),
    getWorkspaceSettings: vi.fn().mockResolvedValue({
      noending_home: "/tmp/noending",
      db_path: "/tmp/noending/data/noending.db",
      home_source: "default_home",
    }),
    openPath: vi.fn().mockResolvedValue(true),
    listSkills: vi.fn().mockResolvedValue({ resources: [], locations: [], warnings: [] }),
    listSkillCatalog: vi.fn().mockResolvedValue({ resources: [], locations: [], warnings: [] }),
    enableSkillAll: vi.fn(),
    disableSkillAll: vi.fn(),
  },
}));

afterEach(() => {
  cleanup();
  localStorage.clear();
  delete document.documentElement.dataset.theme;
});

it("applies and persists themes, then restores system appearance", async () => {
  render(<SettingsView />);
  await screen.findByText("/tmp/noending/data/noending.db");
  fireEvent.click(screen.getByRole("button", { name: "深色" }));
  expect(document.documentElement.dataset.theme).toBe("dark");
  expect(screen.getByRole("button", { name: "深色" }).getAttribute("aria-pressed")).toBe("true");
  fireEvent.click(screen.getByRole("button", { name: "跟随系统" }));
  expect(document.documentElement.dataset.theme).toBeUndefined();
});

it("shows the active storage location without offering to move it", async () => {
  render(<SettingsView />);
  await screen.findByText("/tmp/noending/data/noending.db");
  expect(screen.getByRole("button", { name: "复制存储根目录路径" })).toBeTruthy();
  expect(screen.queryByRole("button", { name: /更改位置/ })).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "/tmp/noending" }));
  await waitFor(() => expect(api.openPath).toHaveBeenCalledWith("/tmp/noending"));
});

beforeEach(() => {
  vi.mocked(api.backgroundStatus).mockReset().mockResolvedValue({
    keep_running: true, start_on_login: false, login_configurable: true,
    development: false, version: "0.1.0", pid: 123,
    build_id: "abcdef123456", ready: true, terminals: 0, terminal_ids: [],
  });
  vi.mocked(api.backgroundSetKeepRunning).mockClear();
  vi.mocked(api.backgroundSetStartOnLogin).mockClear();
  vi.mocked(api.backgroundQuit).mockClear();
  vi.mocked(api.backgroundRestart).mockClear();
  clearReadResources();
  viewState.clear(); localStorage.clear();
});

it("controls window close and OS login separately, and confirms the full shutdown", async () => {
  render(<SettingsView />);
  await screen.findByText("正式版 0.1.0");
  const keep = screen.getByRole("checkbox", { name: "关闭窗口后继续运行" }) as HTMLInputElement;
  const login = screen.getByRole("checkbox", { name: "登录系统时启动后台" }) as HTMLInputElement;
  expect(keep.checked).toBe(true);
  expect(login.checked).toBe(false);
  fireEvent.click(login);
  await waitFor(() => expect(login.checked).toBe(true));
  expect(api.backgroundSetStartOnLogin).toHaveBeenCalledWith(true);
  fireEvent.click(keep);
  await waitFor(() => expect(keep.checked).toBe(false));
  expect(api.backgroundSetKeepRunning).toHaveBeenCalledWith(false);
  expect(login.checked).toBe(true);
  fireEvent.click(screen.getByRole("button", { name: "完全退出" }));
  fireEvent.click(screen.getByRole("button", { name: "取消" }));
  expect(api.backgroundQuit).not.toHaveBeenCalled();
  fireEvent.click(screen.getByRole("button", { name: "完全退出" }));
  fireEvent.click(screen.getByRole("button", { name: "确认退出" }));
  expect(api.backgroundQuit).toHaveBeenCalledTimes(1);
  expect(api.backgroundQuit).toHaveBeenCalledWith(true, []);
});

it("confirms interruption of the reviewed terminals and keeps full quit separate", async () => {
  const running = {
    keep_running: true, start_on_login: false, login_configurable: true,
    development: false, version: "0.1.0", pid: 123, build_id: "abcdef123456",
    ready: true, terminals: 1, terminal_ids: ["working"],
  };
  vi.mocked(api.backgroundStatus).mockResolvedValue(running);
  render(<SettingsView />);
  await screen.findByText("1 个运行中的内嵌终端");
  const restart = screen.getByRole("button", { name: "重启后台" }) as HTMLButtonElement;
  expect(restart.disabled).toBe(false);
  expect(screen.getByText("运行中")).toBeTruthy();
  expect(screen.getByText("PID 123")).toBeTruthy();
  expect(screen.getByTitle("abcdef123456").textContent).toContain("abcdef12");
  fireEvent.click(screen.getByRole("button", { name: "完全退出" }));
  expect(screen.getByText(/正在运行的内嵌终端将结束/)).toBeTruthy();
  const restore = screen.getByRole("checkbox", { name: /下次启动时恢复/ }) as HTMLInputElement;
  expect(restore.checked).toBe(true);
  fireEvent.click(restore);
  expect(restore.checked).toBe(false);
  fireEvent.click(screen.getByRole("button", { name: "取消" }));
  fireEvent.click(restart);
  expect(screen.getByRole("dialog", { name: "重启后台？" }).textContent).toContain("重启将结束 1 个内嵌终端");
  expect(screen.getByText(/未发送的草稿可能丢失/)).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: "取消" }));
  expect(api.backgroundRestart).not.toHaveBeenCalled();
  fireEvent.click(restart);
  vi.mocked(api.backgroundStatus).mockResolvedValue({ ...running, terminals: 2, terminal_ids: ["working", "new"] });
  fireEvent(window, new Event(EVT_TERMINALS));
  await screen.findByText("2 个运行中的内嵌终端");
  fireEvent.click(screen.getByRole("button", { name: "确认重启" }));
  expect(api.backgroundRestart).toHaveBeenCalledTimes(1);
  expect(api.backgroundRestart).toHaveBeenCalledWith(["working"]);
  expect(api.backgroundQuit).not.toHaveBeenCalled();
});

it("blocks restart during a backend transition and re-enables it when ready", async () => {
  const status = await api.backgroundStatus();
  vi.mocked(api.backgroundStatus).mockResolvedValueOnce({ ...status, ready: false });
  render(<SettingsView />);
  await screen.findByText("后台正在切换，请稍后再试。");
  const restart = screen.getByRole("button", { name: "重启后台" }) as HTMLButtonElement;
  expect(restart.disabled).toBe(true);
  fireEvent(window, new Event(EVT_TERMINALS));
  await waitFor(() => expect(restart.disabled).toBe(false));
  expect(restart.hasAttribute("aria-describedby")).toBe(false);
  fireEvent.click(restart);
  expect(screen.queryByText(/重启将结束/)).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "确认重启" }));
  expect(api.backgroundRestart).toHaveBeenCalledWith([]);
});

it("keeps a newly reported terminal visible while a preference is being saved", async () => {
  let finish!: () => void;
  vi.mocked(api.backgroundSetKeepRunning).mockReturnValueOnce(new Promise<void>(resolve => { finish = resolve; }));
  render(<SettingsView />);
  const keep = await screen.findByRole("checkbox", { name: "关闭窗口后继续运行" }) as HTMLInputElement;
  fireEvent.click(keep);
  expect(keep.disabled).toBe(true);
  vi.mocked(api.backgroundStatus).mockResolvedValueOnce({
    keep_running: true, start_on_login: false, login_configurable: true,
    development: false, version: "0.1.0", pid: 123, build_id: "abcdef123456",
    ready: true, terminals: 1, terminal_ids: ["first"],
  });
  fireEvent(window, new Event(EVT_TERMINALS));
  await screen.findByText("1 个运行中的内嵌终端");
  finish();
  await waitFor(() => expect(keep.disabled).toBe(false));
  expect(keep.checked).toBe(false);
  const restart = screen.getByRole("button", { name: "重启后台" });
  expect(restart).toHaveProperty("disabled", false);
  fireEvent.click(restart);
  expect(screen.getByText(/重启将结束 1 个内嵌终端/)).toBeTruthy();
});

it("keeps an unsuccessful restart visible and lets the user retry safely", async () => {
  vi.mocked(api.backgroundRestart).mockRejectedValueOnce("后台已在交接");
  render(<SettingsView />);
  await screen.findByText("正式版 0.1.0");
  fireEvent.click(screen.getByRole("button", { name: "重启后台" }));
  fireEvent.click(screen.getByRole("button", { name: "确认重启" }));
  await screen.findByText("后台已在交接");
  expect(screen.queryByRole("button", { name: "确认重启" })).toBeNull();
  expect(api.backgroundQuit).not.toHaveBeenCalled();
  fireEvent.click(screen.getByRole("button", { name: "重启后台" }));
  expect(screen.getByRole("button", { name: "确认重启" })).toBeTruthy();
});

it("shows the resident build, preserves login registration and leaves a failed change unchecked", async () => {
  vi.mocked(api.backgroundStatus).mockResolvedValueOnce({
    keep_running: false, start_on_login: true, login_configurable: false,
    development: true, version: "0.1.0", pid: 321,
    build_id: "test-development", ready: true, terminals: 0, terminal_ids: [],
  });
  vi.mocked(api.backgroundSetKeepRunning).mockRejectedValueOnce("无法保存后台设置");
  render(<SettingsView />);
  await screen.findByText("开发版 0.1.0");
  const login = screen.getByRole("checkbox", { name: "登录系统时启动后台" }) as HTMLInputElement;
  expect(login.checked).toBe(true);
  expect(login.disabled).toBe(true);
  const keep = screen.getByRole("checkbox", { name: "关闭窗口后继续运行" }) as HTMLInputElement;
  fireEvent.click(keep);
  await screen.findByText("无法保存后台设置");
  expect(keep.checked).toBe(false);
  expect(api.backgroundSetStartOnLogin).not.toHaveBeenCalled();
});
