import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { clearRuntimeCatalog } from "../agent-tools/useAgentRuntime";
import { runtimeFixture } from "../agent-tools/runtimeFixtures";
import { viewState } from "../../hooks/useViewState";
import { clearReadResources } from "../../hooks/readResource";
import SettingsView from "./SettingsView";
import { api } from "../../api";
import { EVT_TERMINALS } from "../../app/routes";

vi.mock("@tauri-apps/plugin-dialog", () => ({
  open: vi.fn().mockResolvedValue("/custom/storage/dir"),
}));

vi.mock("../../api", () => ({
  api: {
    backgroundStatus: vi.fn(),
    backgroundRestart: vi.fn().mockResolvedValue(undefined),
    backgroundSetKeepRunning: vi.fn().mockResolvedValue(undefined),
    backgroundSetStartOnLogin: vi.fn().mockResolvedValue(undefined),
    backgroundQuit: vi.fn().mockResolvedValue(undefined),
    getWorkspaceSettings: vi.fn().mockResolvedValue({
      noending_home: "/tmp/noending",
      pending_home: null,
      restart_required: false,
      db_path: "/tmp/noending/data/noending.db",
      home_source: "default_home",
    }),
    setNoendingHome: vi.fn().mockResolvedValue({
      noending_home: "/tmp/noending",
      pending_home: "/custom/storage/dir",
      restart_required: true,
      db_path: "/tmp/noending/data/noending.db",
      home_source: "bootstrap",
    }),
    openPath: vi.fn().mockResolvedValue(true),
    listSkills: vi.fn().mockResolvedValue({ resources: [], locations: [], warnings: [] }),
    listSkillCatalog: vi.fn().mockResolvedValue({ resources: [], locations: [], warnings: [] }),
    enableSkillAll: vi.fn(),
    disableSkillAll: vi.fn(),
    getExtractionSettings: vi.fn(),
    setExtractionSettings: vi.fn(),
    getToolRuntimeSettings: vi.fn(),
    refreshToolRuntimeOptions: vi.fn(),
    desktopLaunchStatus: vi.fn(),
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

it("opens modal to change data storage directory and can submit new path", async () => {
  render(<SettingsView />);
  await screen.findByText("/tmp/noending/data/noending.db");

  fireEvent.click(screen.getByRole("button", { name: "更改位置…" }));
  expect(screen.getByText("更改数据存储目录")).toBeTruthy();
  expect(screen.getByText(/智能体档案、团队任命/)).toBeTruthy();
  expect(screen.getByText(/与记录相同的磁盘卷/)).toBeTruthy();
  expect(screen.getByRole("button", { name: "浏览…" })).toBeTruthy();

  fireEvent.change(screen.getByPlaceholderText("/tmp/noending"), {
    target: { value: "/custom/storage/dir" },
  });
  fireEvent.click(screen.getByRole("button", { name: "登记并在下次启动迁移" }));

  await screen.findByText("待重启生效");
  expect(api.setNoendingHome).toHaveBeenCalledWith("/custom/storage/dir");
});

it("shows the last relocation error beside the active and pending directories", async () => {
  vi.mocked(api.getWorkspaceSettings).mockResolvedValueOnce({
    noending_home: "/tmp/original", db_path: "/tmp/original/data/noending.db",
    pending_home: "/tmp/occupied", restart_required: true, home_source: "bootstrap",
    relocation_error: "目标存储目录已有内容，请选择空目录。",
  });
  render(<SettingsView />);
  await screen.findByText("上次迁移未完成，仍使用原目录");
  expect(screen.getByText("目标存储目录已有内容，请选择空目录。")).toBeTruthy();
  expect(screen.getByText("/tmp/original/data/noending.db")).toBeTruthy();
  expect(screen.getByText("/tmp/occupied")).toBeTruthy();
  expect(screen.queryByText("待重启生效")).toBeNull();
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
  viewState.clear(); localStorage.clear(); clearRuntimeCatalog();
  vi.mocked(api.getExtractionSettings).mockReset().mockResolvedValue({ tool: "codex", runtime: { model: null, provider: null, effort: null } });
  vi.mocked(api.setExtractionSettings).mockReset();
  vi.mocked(api.getToolRuntimeSettings).mockReset().mockImplementation(async agent => runtimeFixture(agent));
  vi.mocked(api.refreshToolRuntimeOptions).mockReset().mockRejectedValue(new Error("catalog unavailable"));
  vi.mocked(api.desktopLaunchStatus).mockReset().mockResolvedValue({ supported: true, enabled: true, connected: false });
});

it("keeps desktop session authorization off the global settings page", async () => {
  render(<SettingsView />);
  await screen.findByText("/tmp/noending/data/noending.db");
  expect(screen.queryByRole("checkbox", { name: /桌面会话授权/ })).toBeNull();
  expect(screen.queryByRole("button", { name: /桌面会话授权/ })).toBeNull();
  expect(api.desktopLaunchStatus).not.toHaveBeenCalled();
});

it("saves extraction settings immediately on selection and handles disable extraction", async () => {
  render(<SettingsView />);
  const tool = await screen.findByRole("button", { name: "运行工具：Codex" });

  const piExpected = { tool: "pi" as const, runtime: { model: null, provider: null, effort: null } };
  vi.mocked(api.setExtractionSettings).mockResolvedValueOnce(piExpected);
  fireEvent.click(tool);
  fireEvent.click(screen.getByRole("option", { name: "Pi" }));
  await waitFor(() => expect(api.setExtractionSettings).toHaveBeenCalledWith(piExpected));

  const runtimeBtn = screen.getByRole("button", { name: "模型与推理设置" });
  fireEvent.click(runtimeBtn);
  fireEvent.click(screen.getByText("推理等级"));
  const highEffortExpected = { tool: "pi" as const, runtime: { model: null, provider: null, effort: "high" } };
  vi.mocked(api.setExtractionSettings).mockResolvedValueOnce(highEffortExpected);
  fireEvent.click(screen.getByRole("button", { name: "high" }));
  await waitFor(() => expect(api.setExtractionSettings).toHaveBeenCalledWith(highEffortExpected));

  const antigravityExpected = { tool: "antigravity" as const, runtime: { model: null, provider: null, effort: null } };
  vi.mocked(api.setExtractionSettings).mockResolvedValueOnce(antigravityExpected);
  fireEvent.click(screen.getByRole("button", { name: "运行工具：Pi" }));
  fireEvent.click(screen.getByRole("option", { name: "Antigravity" }));
  await waitFor(() => expect(api.setExtractionSettings).toHaveBeenCalledWith(antigravityExpected));

  const noneExpected = { tool: "none" as const, runtime: { model: null, provider: null, effort: null } };
  vi.mocked(api.setExtractionSettings).mockResolvedValueOnce(noneExpected);
  fireEvent.click(tool);
  fireEvent.click(screen.getByRole("option", { name: "停用后台提取" }));
  await waitFor(() => expect(api.setExtractionSettings).toHaveBeenCalledWith(noneExpected));
  expect(screen.queryByRole("button", { name: "模型与推理设置" })).toBeNull();
  expect(screen.getByText(/已停用后台提取/)).toBeTruthy();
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
