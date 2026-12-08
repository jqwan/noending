import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { clearRuntimeCatalog } from "../agent-tools/useAgentRuntime";
import { runtimeFixture } from "../agent-tools/runtimeFixtures";
import { viewState } from "../../hooks/useViewState";
import { clearReadResources } from "../../hooks/readResource";
import SettingsView from "./SettingsView";
import { api } from "../../api";

vi.mock("@tauri-apps/plugin-dialog", () => ({
  open: vi.fn().mockResolvedValue("/custom/storage/dir"),
}));

vi.mock("../../api", () => ({
  api: {
    getWorkspaceSettings: vi.fn().mockResolvedValue({
      noending_home: "/tmp/noending",
      default_workspace: "/tmp/noending/workspace",
      pending_home: null,
      restart_required: false,
      db_path: "/tmp/noending/data/noending.db",
      home_source: "default_home",
    }),
    setNoendingHome: vi.fn().mockResolvedValue({
      noending_home: "/tmp/noending",
      default_workspace: "/tmp/noending/workspace",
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
    approveExternalConnector: vi.fn().mockResolvedValue(undefined),
    revokeExternalConnector: vi.fn().mockResolvedValue(undefined),
    codexLaunchStatus: vi.fn(),
    setCodexLaunchEnabled: vi.fn(),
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
  expect(screen.getByRole("button", { name: "浏览…" })).toBeTruthy();

  fireEvent.change(screen.getByPlaceholderText("/tmp/noending"), {
    target: { value: "/custom/storage/dir" },
  });
  fireEvent.click(screen.getByRole("button", { name: "登记并在下次启动迁移" }));

  await screen.findByText("待重启生效");
  expect(api.setNoendingHome).toHaveBeenCalledWith("/custom/storage/dir");
});

it("authorizes a Codex connector from Settings and revokes the same scope", async () => {
  render(<SettingsView />);
  fireEvent.click(screen.getByRole("button", { name: "手动授权" }));
  expect(screen.getByRole("dialog", { name: "Codex 连接器发信授权" })).toBeTruthy();
  fireEvent.change(screen.getByRole("textbox", { name: "配对码" }), { target: { value: " connector-code " } });
  fireEvent.click(screen.getByRole("button", { name: "确认授权" }));
  await waitFor(() => expect(screen.queryByRole("dialog", { name: "Codex 连接器发信授权" })).toBeNull());
  expect(api.approveExternalConnector).toHaveBeenCalledWith("connector-code");
  fireEvent.click(screen.getByRole("button", { name: "手动授权" }));
  fireEvent.click(screen.getByRole("button", { name: "撤销授权" }));
  await waitFor(() => expect(api.revokeExternalConnector).toHaveBeenCalled());
});

beforeEach(() => {
  clearReadResources();
  viewState.clear(); localStorage.clear(); clearRuntimeCatalog();
  vi.mocked(api.getExtractionSettings).mockReset().mockResolvedValue({ tool: "codex", runtime: { model: null, provider: null, effort: null } });
  vi.mocked(api.setExtractionSettings).mockReset();
  vi.mocked(api.getToolRuntimeSettings).mockReset().mockImplementation(async agent => runtimeFixture(agent));
  vi.mocked(api.refreshToolRuntimeOptions).mockReset().mockRejectedValue(new Error("catalog unavailable"));
  vi.mocked(api.codexLaunchStatus).mockReset().mockResolvedValue({ supported: true, enabled: false, connected: false });
  vi.mocked(api.setCodexLaunchEnabled).mockReset().mockImplementation(async enabled => ({ supported: true, enabled, connected: false }));
});

it("enables the trusted Codex launch without requesting a pairing code", async () => {
  render(<SettingsView />);
  const toggle = screen.getByRole("checkbox", { name: "启用 Codex 桌面自动发信" });
  await waitFor(() => expect(toggle).toHaveProperty("disabled", false));
  fireEvent.click(toggle);
  await waitFor(() => expect(toggle).toHaveProperty("checked", true));
  expect(api.setCodexLaunchEnabled).toHaveBeenCalledWith(true);
  expect(screen.queryByRole("textbox", { name: "配对码" })).toBeNull();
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
