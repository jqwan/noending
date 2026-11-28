import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { clearRuntimeCatalog } from "../agent-tools/useAgentRuntime";
import { runtimeFixture } from "../agent-tools/runtimeFixtures";
import { viewState } from "../../hooks/useViewState";
import { clearReadResources } from "../../hooks/readResource";
import SettingsView from "./SettingsView";
import { api } from "../../api";
import type { ProjectCardData, SessionListItem } from "../../types";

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
    listExtractionAgents: vi.fn(),
    listProjectCards: vi.fn(),
    listSessions: vi.fn(),
    setExtractionSettings: vi.fn(),
    getToolRuntimeSettings: vi.fn(),
    refreshToolRuntimeOptions: vi.fn(),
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

beforeEach(() => {
  clearReadResources();
  viewState.clear(); localStorage.clear(); clearRuntimeCatalog();
  vi.mocked(api.getExtractionSettings).mockReset().mockResolvedValue({ tool: "codex", runtime: { model: null, provider: null, effort: null } });
  vi.mocked(api.listExtractionAgents).mockReset().mockResolvedValue([]);
  vi.mocked(api.listProjectCards).mockReset().mockResolvedValue([]);
  vi.mocked(api.listSessions).mockReset().mockResolvedValue([]);
  vi.mocked(api.setExtractionSettings).mockReset();
  vi.mocked(api.getToolRuntimeSettings).mockReset().mockImplementation(async agent => runtimeFixture(agent));
  vi.mocked(api.refreshToolRuntimeOptions).mockReset().mockRejectedValue(new Error("catalog unavailable"));
});

it("saves extraction settings immediately on selection and handles disable extraction", async () => {
  render(<SettingsView />);
  const agent = await screen.findByLabelText("提取 运行工具");

  const piExpected = { tool: "pi" as const, runtime: { model: null, provider: null, effort: null } };
  vi.mocked(api.setExtractionSettings).mockResolvedValueOnce(piExpected);
  fireEvent.change(agent, { target: { value: "pi" } });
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
  fireEvent.click(screen.getByRole("button", { name: "提取 运行工具：Pi" }));
  fireEvent.click(screen.getByText("Antigravity", { selector: ".menu-item-label" }));
  await waitFor(() => expect(api.setExtractionSettings).toHaveBeenCalledWith(antigravityExpected));

  const noneExpected = { tool: "none" as const, runtime: { model: null, provider: null, effort: null } };
  vi.mocked(api.setExtractionSettings).mockResolvedValueOnce(noneExpected);
  fireEvent.change(screen.getByLabelText("提取 运行工具"), { target: { value: "none" } });
  await waitFor(() => expect(api.setExtractionSettings).toHaveBeenCalledWith(noneExpected));
  expect(screen.queryByRole("button", { name: "模型与推理设置" })).toBeNull();
  expect(screen.getByText(/已停用后台提取/)).toBeTruthy();
});

it("selects an extraction agent independently from the tool and clears an unavailable profile", async () => {
  const agent = { id: "assistant-profile", name: "NoEnding 助手" };
  const runtime = { model: null, provider: null, effort: null };
  vi.mocked(api.listExtractionAgents).mockResolvedValue([agent]);
  vi.mocked(api.setExtractionSettings).mockImplementation(async settings => settings);
  const view = render(<SettingsView />);
  const executor = await screen.findByRole("button", { name: "提取智能体：默认提取" });
  await waitFor(() => expect((executor as HTMLButtonElement).disabled).toBe(false));
  fireEvent.click(executor);
  fireEvent.click(screen.getByRole("option", { name: agent.name }));
  await screen.findByRole("button", { name: `提取智能体：${agent.name}` });
  expect(api.setExtractionSettings).toHaveBeenCalledWith({ tool: "codex", runtime, agent_id: agent.id });

  fireEvent.change(screen.getByLabelText("提取 运行工具"), { target: { value: "pi" } });
  await screen.findByRole("button", { name: "提取 运行工具：Pi" });
  expect(api.setExtractionSettings).toHaveBeenLastCalledWith({ tool: "pi", runtime, agent_id: agent.id });

  view.unmount();
  clearReadResources();
  vi.mocked(api.getExtractionSettings).mockResolvedValue({ tool: "pi", runtime, agent_id: agent.id });
  vi.mocked(api.listExtractionAgents).mockResolvedValue([]);
  render(<SettingsView />);
  fireEvent.click(await screen.findByRole("button", { name: "提取智能体：所选智能体不可用" }));
  fireEvent.click(screen.getByRole("option", { name: "默认提取" }));
  await screen.findByRole("button", { name: "提取智能体：默认提取" });
  expect(api.setExtractionSettings).toHaveBeenLastCalledWith({ tool: "pi", runtime, agent_id: null });
});

it("selects an extraction session under a project or agent and keeps the saved choice until a replacement is chosen", async () => {
  const row: ProjectCardData = {
    id: "p", name: "文档", visibility: "normal", kind: "single_directory", name_customized: false,
    path_count: 1, missing_path_count: 0, workstream_count: 0, session_count: 1,
    representative_paths: [], search_paths: [], last_activity_at: null, updated_at: "2026-11-28",
  };
  const session: SessionListItem = {
    id: "sp", title: "文档会话", agent: "codex", root_native_session_id: "native-p", cwd: null,
    workspace_path_id: null, project_id: "p", started_at: null, last_activity_at: null,
    last_conversation_at: null, archived_at: null, source_kind: "codex", latest_message_seq: 4,
  };
  vi.mocked(api.listProjectCards).mockResolvedValue([row, { ...row, id: "a", name: "NoEnding 助手", is_agent: true }]);
  vi.mocked(api.listSessions).mockImplementation(async id => id === "p" ? [session] : [
    { ...session, id: "sa", project_id: "a", title: "助手会话" },
  ]);
  vi.mocked(api.setExtractionSettings).mockImplementation(async settings => {
    vi.mocked(api.getExtractionSettings).mockResolvedValue(settings);
    return settings;
  });

  const view = render(<SettingsView />);
  const picker = await screen.findByRole("button", { name: "项目或智能体：独立后台提取" });
  await waitFor(() => expect((picker as HTMLButtonElement).disabled).toBe(false));
  fireEvent.click(picker);
  fireEvent.click(screen.getByRole("option", { name: "项目 · 文档" }));
  fireEvent.click(await screen.findByRole("button", { name: "提取会话：选择会话" }));
  fireEvent.click(screen.getByRole("option", { name: "文档会话" }));
  await screen.findByRole("button", { name: "提取会话：文档会话" });
  expect(api.setExtractionSettings).toHaveBeenLastCalledWith(expect.objectContaining({ session: { project_id: "p", session_id: "sp" } }));
  expect(screen.queryByLabelText("提取 运行工具")).toBeNull();

  fireEvent.click(screen.getByRole("button", { name: "项目或智能体：项目 · 文档" }));
  fireEvent.click(screen.getByRole("option", { name: "智能体 · NoEnding 助手" }));
  fireEvent.click(await screen.findByRole("button", { name: "提取会话：选择会话" }));
  expect(screen.queryByRole("option", { name: "文档会话" })).toBeNull();
  expect(api.setExtractionSettings).toHaveBeenCalledTimes(1);
  fireEvent.click(screen.getByRole("option", { name: "助手会话" }));
  await screen.findByRole("button", { name: "提取会话：助手会话" });
  expect(api.listSessions).toHaveBeenCalledWith("a", "codex", "unarchived");

  view.unmount();
  clearReadResources();
  render(<SettingsView />);
  await screen.findByRole("button", { name: "提取会话：助手会话" });
  fireEvent.click(screen.getByRole("button", { name: "项目或智能体：智能体 · NoEnding 助手" }));
  fireEvent.click(screen.getByRole("option", { name: "独立后台提取" }));
  await screen.findByLabelText("提取 运行工具");
  expect(api.setExtractionSettings).toHaveBeenLastCalledWith(expect.objectContaining({ session: null }));
});
