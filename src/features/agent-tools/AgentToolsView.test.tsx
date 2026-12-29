import { clearReadResources } from "../../hooks/readResource";
import { viewState } from "../../hooks/useViewState";
import { clearRuntimeCatalog } from "./useAgentRuntime";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { runtimeFixture, toolStatus } from "./runtimeFixtures";
import AgentToolsView, { clearAgentToolsCache } from "./AgentToolsView";
import { open } from "@tauri-apps/plugin-dialog";
import { api } from "../../api";
import type { AgentToolStatusEntry, IngestSource, IngestTaskStatus } from "../../types";

vi.mock("@tauri-apps/plugin-dialog", () => ({
  open: vi.fn(),
}));

vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn().mockResolvedValue(() => {}),
}));

vi.mock("../../api", () => ({
  api: {
    getOperationStatus: vi.fn().mockResolvedValue([]), matchObjects: vi.fn().mockResolvedValue([]),
    listGuideFiles: vi.fn().mockResolvedValue([]),
    applyGuideTemplate: vi.fn(),
    revealGuideFile: vi.fn().mockResolvedValue(undefined),
    listAgentTemplates: vi.fn().mockResolvedValue({ templates: [], unreadable_templates: [] }),
    listPackages: vi.fn(async () => ({ packages: [], warnings: [] })),
    getSessionTerminalStates: vi.fn(async (ids: string[]) => Object.fromEntries(ids.map(id => [id, { available: true, reason: null }]))),
    getToolStatus: vi.fn(),
    getDispatchSettings: vi.fn(),
    setDispatchSettings: vi.fn(),
    getModelAvailability: vi.fn(),
    desktopLaunchStatus: vi.fn(),
    getToolRuntimeSettings: vi.fn(),
    refreshToolRuntimeOptions: vi.fn(),
    redetectTool: vi.fn(),
    getDefaultTool: vi.fn(),
    listIngestSources: vi.fn(),
    addIngestSource: vi.fn(),
    removeIngestSource: vi.fn(),
    reconcileSource: vi.fn(),
    reingestSource: vi.fn(),
    reconcileAll: vi.fn(),
    getIngestionStatus: vi.fn(),
    listWorkstreamCards: vi.fn(),
    listSessions: vi.fn(),
    getSessionCountsByTool: vi.fn(),
    getToolLatestActivities: vi.fn(),
  },
}));

const mockToolStatus: Record<string, AgentToolStatusEntry> = {
  codex: toolStatus("Codex", { executable: "/usr/local/bin/codex", version: "codex 0.1.0", desktop_app: "ChatGPT" }),
  claude_code: toolStatus("Claude Code", { executable: "/opt/homebrew/bin/claude", version: "claude 1.0.0" }),
  antigravity: toolStatus("Antigravity", { executable: "/usr/local/bin/antigravity", version: "1.0", desktop_app: "Antigravity" }),
  pi: toolStatus("Pi", { terminal_cli: true, launch_enabled: false }),
};

const mockSources: IngestSource[] = [
  {
    id: "src-1",
    agent: "claude_code",
    path: "~/.claude/projects",
    origin: "default",
    exists: true,
  },
  {
    id: "src-2",
    agent: "antigravity",
    path: "~/.gemini/antigravity",
    origin: "default",
    exists: true,
  },
  {
    id: "src-3",
    agent: "antigravity",
    path: "~/.gemini/antigravity-cli",
    origin: "default",
    exists: true,
  },
];

const mockIngestStatus: IngestTaskStatus = {
  scope: "reconcile_all",
  started_at: "2026-10-05T14:00:00Z",
  finished_at: "2026-10-05T14:01:00Z",
  discovered: 5,
  messages: 12,
  error: null,
};

const priorities = () => (["pi", "codex", "claude_code", "antigravity"] as const).map((agent, index) =>
  ({ agent, enabled: index < 2, model: null, provider: null, preserve_exclusions: false }));

async function dispatchDialog() {
  render(<AgentToolsView navigate={vi.fn()} />);
  const openDialog = await screen.findByRole("button", { name: "自动派工设置" });
  await act(async () => { fireEvent.click(openDialog); });
  return within(screen.getByRole("dialog", { name: "自动派工设置" }));
}

async function addModel(tool = "Codex") {
  const settings = within(screen.getByRole("dialog", { name: "自动派工设置" }));
  const trigger = settings.getByRole("button", { name: "添加模型" });
  trigger.focus();
  await act(async () => { fireEvent.click(trigger); });
  const picker = within(screen.getByRole("dialog", { name: "添加模型" }));
  if (!picker.queryByRole("button", { name: "运行工具：" + tool })) {
    fireEvent.click(picker.getByRole("button", { name: /^运行工具：/ }));
    const option = await screen.findByRole("option", { name: tool });
    await act(async () => { fireEvent.click(option); });
  }
  return picker;
}

beforeEach(() => {
  clearReadResources();
  vi.mocked(api.getDispatchSettings).mockReset().mockResolvedValue(priorities());
  vi.mocked(api.setDispatchSettings).mockReset().mockResolvedValue(undefined);
  vi.mocked(api.getModelAvailability).mockReset().mockImplementation(async agent => ({
    agent, enabled: true, refreshing: false, choices: [{ model: agent + "-model", provider: null, state: "unknown", reason: null }],
    quotas: [], checked_at: null, note: null,
  }));
  vi.mocked(api.listGuideFiles).mockReset().mockResolvedValue([]);
  vi.mocked(api.applyGuideTemplate).mockReset();
  vi.mocked(api.revealGuideFile).mockClear();
  viewState.clear();
  localStorage.clear();
  clearRuntimeCatalog();
  clearAgentToolsCache();
  vi.mocked(api.getToolRuntimeSettings).mockReset().mockImplementation(async (agent) => runtimeFixture(agent));
  vi.mocked(api.refreshToolRuntimeOptions).mockReset().mockResolvedValue({ ...runtimeFixture(), model_source: "dynamic", models: [{ id: "listed-model", display_name: "Listed", provider: null, supported_efforts: ["low"] }] });
  vi.mocked(api.redetectTool).mockReset().mockResolvedValue(runtimeFixture());
  vi.mocked(api.addIngestSource).mockReset();
  vi.mocked(open).mockReset().mockResolvedValue(null);
  vi.mocked(api.getToolStatus).mockReset().mockResolvedValue(mockToolStatus);
  vi.mocked(api.desktopLaunchStatus).mockReset().mockResolvedValue({ supported: false, enabled: false, connected: false });
  vi.mocked(api.getDefaultTool).mockReset().mockResolvedValue("codex");
  vi.mocked(api.listIngestSources).mockReset().mockResolvedValue(mockSources);
  vi.mocked(api.getIngestionStatus).mockReset().mockResolvedValue(mockIngestStatus);
  vi.mocked(api.reconcileSource).mockReset().mockResolvedValue({ queued: true });
  vi.mocked(api.reingestSource).mockReset().mockResolvedValue({ queued: true });
  vi.mocked(api.reconcileAll).mockReset().mockResolvedValue({ queued: true });
  vi.mocked(api.removeIngestSource).mockReset().mockResolvedValue(undefined);
  vi.mocked(api.listWorkstreamCards).mockReset().mockResolvedValue([]);
  vi.mocked(api.listSessions).mockReset().mockResolvedValue([]);
  vi.mocked(api.getSessionCountsByTool).mockReset().mockResolvedValue({});
  vi.mocked(api.getToolLatestActivities).mockReset().mockResolvedValue({});
});

afterEach(cleanup);

describe("AgentToolsView", () => {
  it("applies a global guide immediately and reports duplicate appends from disk", async () => {
    const scope = { kind: "tool", tool: "claude_code" };
    const guide = { filename: "CLAUDE.md", path: "/user/.claude/CLAUDE.md", revision: "v1",
      state: "current" as const, content: "我的规则", preset: "## 预置原则" };
    vi.mocked(api.listGuideFiles).mockResolvedValue([guide]);
    const latest = { ...guide, content: "外部修改\n\n## 预置原则", revision: "v2" };
    vi.mocked(api.applyGuideTemplate)
      .mockResolvedValueOnce({ status: "applied", file: latest })
      .mockResolvedValueOnce({ status: "unchanged", file: latest });
    render(<AgentToolsView initialTool="claude_code" navigate={vi.fn()} />);
    const card = within(await screen.findByRole("region", { name: "全局运行指南" }));
    expect(api.listGuideFiles).toHaveBeenCalledWith(scope);
    fireEvent.click(card.getByRole("button", { name: "打开指南所在位置" }));
    expect(api.revealGuideFile).toHaveBeenCalledWith(scope, guide.path);
    const selectPreset = async () => {
      fireEvent.click(card.getByRole("button", { name: "选择运行指南模板" }));
      const dialog = within(await screen.findByRole("dialog", { name: "选择运行指南模板" }));
      fireEvent.click(dialog.getByRole("radio", { name: "预置指南" }));
      return dialog.getByRole("button", { name: "追加" });
    };
    expect(card.queryByRole("button", { name: "编辑 CLAUDE.md" })).toBeNull();
    fireEvent.click(await selectPreset());
    await card.findByRole("heading", { name: "预置原则" });
    expect(card.getByText("外部修改")).toBeTruthy();
    expect(card.queryByRole("textbox")).toBeNull();
    expect(api.applyGuideTemplate).toHaveBeenCalledWith(scope, guide.path, guide.revision, "append", null);
    fireEvent.click(await selectPreset());
    expect(await card.findByText("已包含该模板，未重复追加。")).toBeTruthy();
    expect(card.getAllByRole("heading", { name: "预置原则" })).toHaveLength(1);
  });

  it.each(["codex", "workbuddy"] as const)("shows read-only desktop support for the %s detail", async agent => {
    vi.mocked(api.desktopLaunchStatus).mockResolvedValue({ supported: true, enabled: true, connected: false });
    render(<AgentToolsView initialTool={agent} navigate={vi.fn()} />);
    const status = await screen.findByText("桌面会话授权 · 已支持");
    expect(api.desktopLaunchStatus).toHaveBeenCalledWith(agent);
    expect(screen.queryByRole("button", { name: /桌面会话授权/ })).toBeNull();
    expect(status.title).toContain(agent === "workbuddy" ? "信任 noending" : "在桌面应用中继续");
    vi.mocked(api.desktopLaunchStatus).mockResolvedValue({ supported: true, enabled: true, connected: true });
    fireEvent.focus(window);
    await screen.findByText("桌面会话授权 · 已连接");
  });

  it("distinguishes unsupported tools and lookup failures", async () => {
    render(<AgentToolsView initialTool="codex" navigate={vi.fn()} />);
    await screen.findByText("桌面会话授权 · 暂不支持");
    vi.mocked(api.desktopLaunchStatus).mockRejectedValue(new Error("error"));
    fireEvent.focus(window);
    await screen.findByText("桌面会话授权 · 状态未知");
  });

  it("renders synchronization counts, configured source counts and both Antigravity formats", async () => {
    render(<AgentToolsView navigate={vi.fn()} />);

    expect(await screen.findByRole("heading", { name: "运行工具" })).toBeTruthy();
    // 验证口径：展示为同步发现 X 条记录，而非新会话数
    expect(await screen.findByText(/同步发现 5 条记录 · 写入 12 条新消息/)).toBeTruthy();

    expect(await screen.findByRole("button", { name: "筛选" })).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "筛选" }));
    expect(screen.getByRole("menuitemcheckbox", { name: "已安装" })).toBeTruthy();
    expect(screen.getByRole("menuitemcheckbox", { name: "已就绪" })).toBeTruthy();
    expect(screen.getByRole("menuitemcheckbox", { name: "未就绪" })).toBeTruthy();
    fireEvent.keyDown(document, { key: "Escape" });

    expect(screen.getByRole("button", { name: "查看 Antigravity 运行工具详情" })).toBeTruthy();
    expect(screen.queryByText("~/.gemini/antigravity-cli")).toBeNull();
  });

  it("opens modal on re-ingest explaining safe rescan", async () => {
    render(<AgentToolsView navigate={vi.fn()} initialTool="claude_code" />);

    const reingestButtons = await screen.findAllByRole("button", { name: "全量同步" });
    fireEvent.click(reingestButtons[0]);

    expect(await screen.findByText(/将清理已失效的旧消息/)).toBeTruthy();
    expect(api.reingestSource).not.toHaveBeenCalled();
    const confirmBtn = screen.getAllByRole("button", { name: "全量同步" });
    // 弹窗内的确认按钮
    fireEvent.click(confirmBtn[confirmBtn.length - 1]);

    await waitFor(() => {
      expect(api.reingestSource).toHaveBeenCalledWith("src-1");
    });
  });

  it("opens native folder picker when clicking + 添加来源目录 and adds source", async () => {
    vi.mocked(open).mockResolvedValue("/custom/sessions/path");
    vi.mocked(api.addIngestSource).mockResolvedValue({
      id: "src-new",
      agent: "codex",
      path: "/custom/sessions/path",
      origin: "user",
      exists: true,
    });

    render(<AgentToolsView navigate={vi.fn()} initialTool="codex" />);

    const addButtons = await screen.findAllByRole("button", { name: "+ 添加来源目录" });
    fireEvent.click(addButtons[0]);

    await waitFor(() => {
      expect(open).toHaveBeenCalled();
      expect(api.addIngestSource).toHaveBeenCalledWith("codex", "/custom/sessions/path");
    });
  });

  it("filters Agents by terminal and desktop availability and readiness", async () => {
    render(<AgentToolsView navigate={vi.fn()} />);

    // Top-right surface buttons exist with TUI active by default
    const tuiBtn = await screen.findByRole("button", { name: "TUI" });
    const desktopBtn = screen.getByRole("button", { name: "桌面端" });
    expect(tuiBtn.getAttribute("aria-pressed")).toBe("true");
    expect(desktopBtn.getAttribute("aria-pressed")).toBe("false");

    // Readiness select exists with options
    const statusSelect = screen.getByRole("button", { name: "筛选" });
    expect(statusSelect).toBeTruthy();

    // Default TUI shows TUI agents
    expect(screen.getByText("Claude Code")).toBeTruthy();
    expect(screen.getByText("Codex")).toBeTruthy();
    expect(screen.getByText("Pi")).toBeTruthy();

    // Filter by unready in TUI: Pi has detected: false
    fireEvent.click(statusSelect);
    fireEvent.click(screen.getByRole("menuitemcheckbox", { name: "未就绪" }));
    expect(screen.getByText("Pi")).toBeTruthy();
    expect(screen.queryByText("Claude Code")).toBeNull();

    // Filter by ready in TUI: Claude Code and Codex are ready
    fireEvent.click(screen.getByRole("menuitemcheckbox", { name: "未就绪" }));
    fireEvent.click(screen.getByRole("menuitemcheckbox", { name: "已就绪" }));
    expect(screen.getByText("Claude Code")).toBeTruthy();
    expect(screen.getByText("Codex")).toBeTruthy();
    expect(screen.queryByText("Pi")).toBeNull();

    // Reset to all
    fireEvent.click(statusSelect);
    fireEvent.click(screen.getByRole("button", { name: "清除筛选" }));
    expect(screen.getByText("Claude Code")).toBeTruthy();

    // Switch to desktop surface
    fireEvent.click(desktopBtn);
    expect(desktopBtn.getAttribute("aria-pressed")).toBe("true");
    expect(tuiBtn.getAttribute("aria-pressed")).toBe("false");

    // Claude Code has desktop_app: null -> hidden in desktop surface
    expect(screen.queryByText("Claude Code")).toBeNull();
    // Codex has desktop_app: "ChatGPT" -> visible
    expect(screen.getByText("Codex")).toBeTruthy();
  });

  it("dispatches incremental sync and removal for the selected custom source", async () => {
    vi.mocked(api.listIngestSources).mockResolvedValue([
      {
        id: "src-user-1",
        agent: "claude_code",
        path: "/custom/path",
        origin: "user",
        exists: true,
      },
    ]);

    render(<AgentToolsView navigate={vi.fn()} initialTool="claude_code" />);

    await screen.findByRole("button", { name: "增量同步" });

    // Incremental sync icon button
    const syncBtn = screen.getByRole("button", { name: "增量同步" });
    expect(syncBtn).toBeTruthy();
    fireEvent.click(syncBtn);
    await waitFor(() => {
      expect(api.reconcileSource).toHaveBeenCalledWith("src-user-1");
    });

    // Remove icon button (only for origin: "user")
    const removeBtn = screen.getByRole("button", { name: "移除此自定义目录" });
    expect(removeBtn).toBeTruthy();
    fireEvent.click(removeBtn);
    await waitFor(() => {
      expect(api.removeIngestSource).toHaveBeenCalledWith("src-user-1");
    });
  });

  it("opens agent details from the overview, triggers card sync, and separates Antigravity source formats", async () => {
    const navigate = vi.fn();
    const view = render(<AgentToolsView navigate={navigate} />);
    await screen.findByText("Claude Code");

    // Card incremental sync
    const syncBtn = screen.getByRole("button", { name: "增量同步 Claude Code" });
    fireEvent.click(syncBtn);
    await waitFor(() => expect(api.reconcileSource).toHaveBeenCalledWith("src-1"));

    // Navigate to details
    fireEvent.click(await screen.findByRole("button", { name: "查看 Antigravity 运行工具详情" }));
    expect(navigate).toHaveBeenCalledWith({ view: "agent-tools", agent: "antigravity" });
    view.unmount();

    render(<AgentToolsView navigate={navigate} initialTool="antigravity" />);
    expect(await screen.findByText("Desktop 格式")).toBeTruthy();
    expect(screen.getByText("CLI 格式")).toBeTruthy();
    await screen.findByText("~/.gemini/antigravity-cli");
    vi.mocked(api.reconcileSource).mockClear();
    fireEvent.click(screen.getByRole("button", { name: "增量同步全部" }));
    await waitFor(() => expect(api.reconcileSource).toHaveBeenCalledTimes(2));
    expect(api.reconcileSource).toHaveBeenCalledWith("src-2");
    expect(api.reconcileSource).toHaveBeenCalledWith("src-3");
    expect(api.reconcileAll).not.toHaveBeenCalled();
  });

  it("interleaves catalog and manual models with other tools and preserves disabled entries", async () => {
    render(<AgentToolsView navigate={vi.fn()} />);
    await screen.findByText("codex-model");
    const open = screen.getByRole("button", { name: "自动派工设置" });
    expect(open.textContent).toBe("");
    expect(open.title).toBe("自动派工设置");
    expect(open.querySelector("svg")).toBeTruthy();
    expect(api.getDispatchSettings).not.toHaveBeenCalled();
    fireEvent.click(open);
    const dialog = within(screen.getByRole("dialog", { name: "自动派工设置" }));
    const boxes = await dialog.findAllByRole("checkbox");
    expect(boxes.map(box => box.getAttribute("aria-label"))).toEqual(["Pi", "Codex", "Claude Code", "Antigravity"]);
    expect(dialog.queryByRole("button", { name: /上移|下移|全部停用/ })).toBeNull();
    const catalog = await addModel();
    expect(dialog.queryByRole("searchbox")).toBeNull();
    fireEvent.click(await catalog.findByRole("button", { name: "listed-model" }));
    expect(document.activeElement).toBe(dialog.getByRole("button", {name:"添加模型"}));
    expect(dialog.queryByRole("checkbox", { name: "Codex" })).toBeNull();
    fireEvent.click(dialog.getByRole("checkbox", { name:"Codex · listed-model" }));
    const picker = await addModel();
    fireEvent.click(picker.getByRole("button", { name:"手动输入" }));
    const input = picker.getByRole("textbox", { name:"模型标识" });
    fireEvent.change(input, { target:{value:"listed-model"} });
    expect(picker.getByRole("button", {name:"添加"})).toHaveProperty("disabled",true);
    fireEvent.change(input, { target:{value:" custom "} });
    fireEvent.keyDown(input, {key:"Enter", isComposing:true});
    expect(dialog.queryByRole("checkbox", {name:"Codex · custom"})).toBeNull();
    fireEvent.keyDown(input, {key:"Enter"});
    fireEvent.click(dialog.getByRole("checkbox", {name:"Codex · custom"}));
    const grip = dialog.getByRole("button", { name:"拖动 Codex · listed-model" });
    grip.focus();
    fireEvent.keyDown(grip, {key:"ArrowUp"});
    expect(document.activeElement).toBe(grip);
    fireEvent.keyDown(grip, {key:"ArrowUp"});
    dialog.getByText("Codex · listed-model 已移至第 1 位");
    expect(api.setDispatchSettings).not.toHaveBeenCalled();
    fireEvent.click(dialog.getByRole("button", { name: "保存" }));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    expect(vi.mocked(api.setDispatchSettings).mock.calls[0][0]).toEqual([
      {agent:"codex",model:"listed-model",provider:null,enabled:false,preserve_exclusions:false},
      {agent:"pi",model:null,provider:null,enabled:true,preserve_exclusions:false},
      {agent:"codex",model:"custom",provider:null,enabled:true,preserve_exclusions:false},
      {agent:"claude_code",model:null,provider:null,enabled:false,preserve_exclusions:false},
      {agent:"antigravity",model:null,provider:null,enabled:false,preserve_exclusions:false},
    ]);
    fireEvent.click(screen.getByRole("button", { name: "桌面端" }));
    expect(screen.queryByRole("button", { name: "自动派工设置" })).toBeNull();
  });

  it("closes only the model picker on Escape and keeps pending settings when the catalog fails", async () => {
    vi.mocked(api.refreshToolRuntimeOptions).mockRejectedValueOnce(new Error("目录暂不可用"));
    const dialog = await dispatchDialog();
    fireEvent.click(dialog.getByRole("checkbox", {name:"Codex"}));
    const picker = await addModel();
    await picker.findByText(/目录暂不可用/);
    fireEvent.click(picker.getByRole("button", {name:"手动输入"}));
    fireEvent.click(picker.getByRole("button", {name:"运行工具：Codex"}));
    fireEvent.click(await screen.findByRole("option", {name:"Pi"}));
    picker.getByRole("textbox", {name:"供应商"});
    expect(api.getToolRuntimeSettings).not.toHaveBeenCalledWith("pi");
    const input = picker.getByRole("textbox", {name:"模型标识"});
    fireEvent.change(input, {target:{value:"unsaved"}});
    fireEvent.keyDown(input, {key:"Escape"});
    expect(screen.queryByRole("dialog", {name:"添加模型"})).toBeNull();
    expect(dialog.getByRole("checkbox", {name:"Codex"})).toHaveProperty("checked",false);
    expect(document.activeElement).toBe(dialog.getByRole("button", {name:"添加模型"}));
    expect(api.setDispatchSettings).not.toHaveBeenCalled();
  });

  it("keeps Pi providers distinct and checks duplicates even when a row is off", async () => {
    vi.mocked(api.refreshToolRuntimeOptions).mockImplementation(async agent => ({
      ...runtimeFixture(agent), model_source:"dynamic",
      models: agent === "pi" ? ["a", "b"].map(provider => ({id:"same",provider,display_name:null,supported_efforts:[]})) : [],
    }));
    const dialog = await dispatchDialog();
    const catalog = await addModel("Pi");
    const search = catalog.getByRole("searchbox", {name:"筛选模型"});
    await catalog.findByRole("button", {name:"b / same"});
    fireEvent.change(search, {target:{value:"a /"}});
    expect(catalog.queryByRole("button", {name:"b / same"})).toBeNull();
    fireEvent.click(catalog.getByRole("button", {name:"a / same"}));
    fireEvent.click(dialog.getByRole("checkbox", {name:"Pi · a / same"}));
    const picker = await addModel("Pi");
    fireEvent.click(picker.getByRole("button", {name:"手动输入"}));
    const input = picker.getByRole("textbox", {name:"模型标识"});
    fireEvent.change(input, {target:{value:"-invalid"}});
    expect(picker.getByRole("button", {name:"添加"})).toHaveProperty("disabled", true);
    fireEvent.change(input, {target:{value:"a/same"}});
    expect(picker.getByRole("button", {name:"添加"})).toHaveProperty("disabled", true);
    fireEvent.change(input, {target:{value:"same"}});
    fireEvent.change(picker.getByRole("textbox", {name:"供应商"}), {target:{value:" b "}});
    fireEvent.click(picker.getByRole("button", {name:"添加"}));
    fireEvent.click(dialog.getByRole("checkbox", {name:"Pi · b / same"}));
    fireEvent.keyDown(dialog.getByRole("button", {name:"拖动 Pi · b / same"}), {key:"ArrowDown"});
    fireEvent.click(dialog.getByRole("button", {name:"保存"}));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    const settings = vi.mocked(api.setDispatchSettings).mock.calls[0][0];
    expect(settings.filter(row => row.agent === "pi")).toEqual([
      {agent:"pi", model:"same", provider:"a", enabled:false, preserve_exclusions:false},
      {agent:"pi", model:"same", provider:"b", enabled:true, preserve_exclusions:false},
    ]);
    expect(settings.map(row => row.agent)).toEqual(["pi","codex","pi","claude_code","antigravity"]);
  });

  it("removes individual models, explicitly restores the default and saves all off with legacy limits", async () => {
    const initial = priorities();
    initial[1].preserve_exclusions = true;
    initial[2].preserve_exclusions = true;
    vi.mocked(api.getDispatchSettings).mockResolvedValueOnce(initial);
    const dialog = await dispatchDialog();
    const catalog = await addModel();
    fireEvent.click(await catalog.findByRole("button", {name:"listed-model"}));
    const picker = await addModel();
    fireEvent.click(picker.getByRole("button", {name:"手动输入"}));
    fireEvent.change(picker.getByRole("textbox", {name:"模型标识"}), {target:{value:"extra"}});
    fireEvent.click(picker.getByRole("button", {name:"添加"}));
    expect(dialog.queryByRole("button", {name:"Codex 改为沿用原模型"})).toBeNull();
    fireEvent.click(dialog.getByRole("button", {name:"移除 Codex · listed-model"}));
    fireEvent.click(dialog.getByRole("button", {name:"清除旧限制"}));
    fireEvent.click(dialog.getByRole("button", {name:"Codex 改为沿用原模型"}));
    dialog.getByText(/仍按旧设置排除/);
    for (const box of dialog.getAllByRole("checkbox", {checked:true})) fireEvent.click(box);
    dialog.getByText(/关闭本机自动派工/);
    fireEvent.click(dialog.getByRole("button", {name:"保存"}));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    expect(api.setDispatchSettings).toHaveBeenCalledWith(priorities().map(row =>
      ({...row,enabled:false,preserve_exclusions:row.agent === "codex"})));
  });

  it("cancels an interrupted drag and then moves a model across tools", async () => {
    const [pi, codex, claude, antigravity] = priorities();
    vi.mocked(api.getDispatchSettings).mockResolvedValueOnce([
      pi, {...codex, model:"first"}, claude, antigravity, {...codex, model:"last", enabled:false},
    ]);
    const dialog = await dispatchDialog();
    const grip = await dialog.findByRole("button", {name:"拖动 Codex · last"});
    const order = () => dialog.getAllByRole("checkbox").map(box => box.getAttribute("aria-label"));
    const target = dialog.getByRole("checkbox", {name:"Pi"}).closest<HTMLElement>("[data-order-row]")!;
    vi.spyOn(target, "getBoundingClientRect").mockReturnValue(new DOMRect(0, 10, 300, 40));
    grip.setPointerCapture = vi.fn();
    vi.stubGlobal("PointerEvent", class extends MouseEvent { pointerId = 1; isPrimary = true; });
    try {
      const drag = () => {
        fireEvent.pointerDown(grip, {button:0});
        fireEvent.pointerMove(grip, {clientY:25});
      };
      drag();
      fireEvent.pointerCancel(grip);
      expect(order()[0]).toBe("Pi");
      expect(dialog.getByRole("button", {name:"保存"})).toHaveProperty("disabled", true);
      drag();
      fireEvent.pointerUp(grip);
      expect(order()).toEqual(["Codex · last","Pi","Codex · first","Claude Code","Antigravity"]);
      expect(dialog.getByRole("checkbox", {name:"Codex · last"})).toHaveProperty("checked",false);
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it("rejects a default and a disabled model of the same tool rather than silently widening the selection", async () => {
    const initial = priorities();
    vi.mocked(api.getDispatchSettings).mockResolvedValueOnce([...initial, {...initial[1], model:"old", enabled:false}]);
    const dialog = await dispatchDialog();
    await dialog.findByRole("button", {name:"重试读取"});
    expect(dialog.queryByRole("button", {name:"保存"})).toBeNull();
    expect(api.setDispatchSettings).not.toHaveBeenCalled();
  });

  it("prevents saving after a failed read and keeps dispatch edits for retry or cancellation", async () => {
    vi.mocked(api.getDispatchSettings).mockRejectedValueOnce("读取失败");
    vi.mocked(api.setDispatchSettings).mockRejectedValueOnce("写入失败");
    render(<AgentToolsView navigate={vi.fn()} />);
    await screen.findByText("codex-model");
    fireEvent.click(screen.getByRole("button", { name: "自动派工设置" }));
    const dialog = within(screen.getByRole("dialog", { name: "自动派工设置" }));
    await dialog.findByText("读取失败");
    expect(dialog.queryByRole("button", { name: "保存" })).toBeNull();
    fireEvent.click(dialog.getByRole("button", { name: "重试读取" }));
    fireEvent.click(await dialog.findByRole("checkbox", { name: "Claude Code" }));
    fireEvent.click(dialog.getByRole("checkbox", { name: "Pi" }));
    fireEvent.keyDown(dialog.getByRole("button", { name: "拖动 Claude Code" }), {key:"ArrowDown"});
    fireEvent.click(dialog.getByRole("button", { name: "保存" }));
    await dialog.findByText("写入失败");
    expect(vi.mocked(api.setDispatchSettings).mock.calls[0][0].filter(row => row.enabled).map(row=>row.agent)).toEqual(["codex", "claude_code"]);
    expect(dialog.getAllByRole("checkbox").map(box => box.getAttribute("aria-label"))).toEqual(["Pi", "Codex", "Antigravity", "Claude Code"]);
    fireEvent.click(dialog.getByRole("button", { name: "取消" }));
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(api.setDispatchSettings).toHaveBeenCalledOnce();
  });

  it("shows local model status on installed TUI cards and rows without opening tool details", async () => {
    const navigate = vi.fn();
    render(<AgentToolsView navigate={navigate} />);
    const card = within(await screen.findByRole("group", { name: "Codex 模型可用性" }));
    expect(card.getByText("codex-model")).toBeTruthy();
    expect(screen.queryByRole("group", { name: "Pi 模型可用性" })).toBeNull();
    expect(api.getToolRuntimeSettings).not.toHaveBeenCalled();
    expect(api.getModelAvailability).not.toHaveBeenCalledWith(expect.anything(), true);
    fireEvent.click(card.getByRole("button", { name: "刷新 Codex 模型可用性" }));
    await waitFor(() => expect(api.getModelAvailability).toHaveBeenCalledWith("codex", true));
    fireEvent.click(card.getByRole("button", { name: /模型可用性与额度/ }));
    const dialog = await screen.findByRole("dialog", { name: /Codex · 模型可用性与额度/ });
    fireEvent.keyDown(dialog, { key: "Escape" });
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(navigate).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole("button", { name: "列表视图" }));
    await screen.findByText("codex-model");
    fireEvent.click(screen.getByRole("button", { name: "桌面端" }));
    expect(screen.queryByText("codex-model")).toBeNull();
  });

  it("restores the catalog after restart, replaces successful results and keeps them on failure", async () => {
    render(<AgentToolsView navigate={vi.fn()} initialTool="codex" />);
    expect(await screen.findByText("模型与思考等级")).toBeTruthy();
    expect(api.refreshToolRuntimeOptions).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole("button", { name: "刷新模型列表" }));
    await screen.findByText(/来自 CLI · 1 个模型/);
    expect(await screen.findByText("Listed")).toBeTruthy();
    expect(screen.getByText(/思考档位：low/)).toBeTruthy();
    cleanup();
    viewState.clear(); // Restart memory, retain persistent preferences.
    render(<AgentToolsView navigate={vi.fn()} initialTool="codex" />);
    expect(await screen.findByText("Listed")).toBeTruthy();
    expect(api.refreshToolRuntimeOptions).toHaveBeenCalledTimes(1);

    vi.mocked(api.refreshToolRuntimeOptions).mockResolvedValue({ ...runtimeFixture(), model_source: "dynamic", models: [{ id: "replacement", display_name: "Replacement", provider: null, supported_efforts: ["high"] }] });
    fireEvent.click(screen.getByRole("button", { name: "刷新模型列表" }));
    await screen.findByText("Replacement");
    expect(screen.queryByText("Listed")).toBeNull();
    expect(screen.getByText(/思考档位：high/)).toBeTruthy();

    vi.mocked(api.refreshToolRuntimeOptions).mockResolvedValue({ ...runtimeFixture(), model_source: "unavailable", models: [], warnings: ["CLI offline"] });
    fireEvent.click(screen.getByRole("button", { name: "刷新模型列表" }));
    expect(await screen.findByRole("alert")).toHaveProperty("textContent", "Error: CLI offline");
    expect(screen.getByText("Replacement")).toBeTruthy();
    cleanup();
    viewState.clear();
    render(<AgentToolsView navigate={vi.fn()} initialTool="codex" />);
    expect(await screen.findByText("Replacement")).toBeTruthy();
  });

  it("never reports zero sessions while the tool list is pending or has failed", async () => {
    let reject!: (reason: Error) => void;
    vi.mocked(api.listSessions).mockImplementationOnce(() => new Promise((_, fail) => { reject = fail; }));
    render(<AgentToolsView navigate={vi.fn()} initialTool="codex" />);
    await screen.findByRole("button", { name: "新建会话" });
    expect(screen.queryByText("会话（0）")).toBeNull();
    expect(screen.queryByText("该 运行工具 下还没有会话。")).toBeNull();
    reject(new Error("读取列表失败"));
    expect(await screen.findByText(/读取列表失败/)).toBeTruthy();
    expect(screen.queryByText("会话（0）")).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "重试读取" }));
    expect(await screen.findByText("会话（0）")).toBeTruthy();
  });

  it("displays agent detail sessions with new session action and repairs unreadable defaults", async () => {
    const navigate = vi.fn();
    render(<AgentToolsView navigate={navigate} initialTool="codex" />);
    expect(await screen.findByText("模型与思考等级")).toBeTruthy();
    expect(screen.getByText("会话（0）")).toBeTruthy();
    expect(screen.getByText("该 运行工具 下还没有会话。")).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "新建会话" }));
    expect(navigate).toHaveBeenCalledWith({ view: "new-session", agent: "codex" });

    // Displays alert when runtime settings fail to load
    cleanup();
    vi.mocked(api.getToolRuntimeSettings).mockRejectedValueOnce(new Error("配置损坏"));
    render(<AgentToolsView navigate={vi.fn()} initialTool="codex" />);
    expect((await screen.findByRole("alert")).textContent).toContain("配置损坏");
  });

  it("displays normalized CLI status, session count and toggles between card and list view", async () => {
    vi.mocked(api.getSessionCountsByTool).mockResolvedValue({ codex: 602 });
    vi.mocked(api.getToolStatus).mockResolvedValue({
      ...mockToolStatus,
      pi: { ...mockToolStatus.pi, detected: false, version: null },
    });
    render(<AgentToolsView navigate={vi.fn()} />);
    await screen.findByText("Claude Code");
    expect(screen.getByText("Claude Code CLI v1.0.0")).toBeTruthy();
    expect(screen.getByText("Codex CLI v0.1.0")).toBeTruthy();
    expect(screen.getByText("602 个会话")).toBeTruthy();
    expect(within(screen.getByRole("button", { name: "查看 Pi 运行工具详情" })).getByText("未检测到 CLI")).toBeTruthy();
    expect(api.listSessions).not.toHaveBeenCalled();
    expect(screen.queryByText(/仅同步历史/)).toBeNull();

    // Toggle to list view and back
    expect(screen.getByRole("button", { name: "卡片视图" }).getAttribute("aria-pressed")).toBe("true");
    fireEvent.click(screen.getByRole("button", { name: "列表视图" }));
    expect(screen.getByRole("button", { name: "列表视图" }).getAttribute("aria-pressed")).toBe("true");
    expect(screen.getByRole("button", { name: "卡片视图" }).getAttribute("aria-pressed")).toBe("false");
    expect(screen.getByText("Codex CLI v0.1.0")).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "卡片视图" }));
    expect(screen.getByRole("button", { name: "卡片视图" }).getAttribute("aria-pressed")).toBe("true");
    await screen.findByText("codex-model");
  });

  it("offers history controls without launch settings for ingestion-only agents", async () => {
    render(<AgentToolsView navigate={vi.fn()} initialTool="dsh" />);
    await screen.findByText("该 运行工具 不支持新建终端会话，可同步历史会话。");
    expect(screen.queryByText("模型与思考等级")).toBeNull();
    expect(api.getToolRuntimeSettings).not.toHaveBeenCalled();
  });

});

it("uses lookup aliases while keeping the selected capability filter", async () => {
  vi.mocked(api.matchObjects).mockResolvedValue(["claude_code"]);
  render(<AgentToolsView navigate={vi.fn()} />);
  await screen.findByRole("button", { name: "查看 Claude Code 运行工具详情" });
  fireEvent.change(screen.getByRole("textbox", {name:"搜索运行工具"}), {target:{value:"claude"}});
  await screen.findByRole("button", { name: "查看 Claude Code 运行工具详情" });
  expect(screen.queryByRole("button", {name:"查看 Codex 运行工具详情"})).toBeNull();
  expect(api.matchObjects).toHaveBeenCalledWith("agent_tool","claude", expect.any(Array));
  fireEvent.click(screen.getByRole("button", { name: "桌面端" }));
  expect(screen.queryByRole("button", { name: "查看 Claude Code 运行工具详情" })).toBeNull();
});

it("sorts agents by recent activity, name, and session count", async () => {
  vi.mocked(api.getToolLatestActivities).mockResolvedValue({
    pi: "2026-10-17T01:00:00Z",
    claude_code: "2026-10-16T01:00:00Z",
  });
  vi.mocked(api.getSessionCountsByTool).mockResolvedValue({
    antigravity: 10,
    codex: 5,
  });
  const { container } = render(<AgentToolsView navigate={vi.fn()} />);
  await screen.findByRole("button", { name: "查看 Pi 运行工具详情" });

  // Default is "recent": Pi is latest active -> first card
  const cards = container.querySelectorAll(".agent-card");
  expect(cards[0].getAttribute("aria-label")).toContain("Pi");
  expect(cards[1].getAttribute("aria-label")).toContain("Claude Code");

  // Switch to "sessions"
  fireEvent.click(screen.getByRole("button", { name: /^排序：/ }));
  fireEvent.click(screen.getByRole("menuitemradio", { name: "会话数" }));
  const cardsBySessions = container.querySelectorAll(".agent-card");
  expect(cardsBySessions[0].getAttribute("aria-label")).toContain("Antigravity");
  expect(cardsBySessions[1].getAttribute("aria-label")).toContain("Codex");

  // Switch to "name"
  fireEvent.click(screen.getByRole("button", { name: /^排序：/ }));
  fireEvent.click(screen.getByRole("menuitemradio", { name: "名称" }));
  const cardsByName = container.querySelectorAll(".agent-card");
  expect(cardsByName[0].getAttribute("aria-label")).toContain("Antigravity");
  expect(cardsByName[1].getAttribute("aria-label")).toContain("Claude Code");
});

it("syncs all registered sources and keeps the button busy while queued", async () => {
  vi.mocked(api.listIngestSources).mockResolvedValue(mockSources);
  vi.mocked(api.getToolStatus).mockResolvedValue({});
  render(<AgentToolsView navigate={vi.fn()} />);
  const button = await screen.findByRole("button", { name: "增量同步全部" });
  vi.mocked(api.getIngestionStatus).mockResolvedValue({ scope: "reconcile_all", started_at: null, finished_at: null, discovered: 0, messages: 0, error: null });
  fireEvent.click(button);
  await waitFor(() => expect(api.reconcileAll).toHaveBeenCalledWith());
  await waitFor(() => expect(screen.getByText(/最近一次同步：增量扫描全部来源 · 正在同步中/)).toBeTruthy());
  expect(screen.queryByText("后台处理中…")).toBeNull();
  expect((button as HTMLButtonElement).disabled).toBe(true);
  expect(api.reconcileSource).not.toHaveBeenCalled();
});

it("renders immediately without flash when cached data is available", async () => {
  const view1 = render(<AgentToolsView navigate={vi.fn()} />);
  await screen.findByText("Claude Code CLI v1.0.0");
  view1.unmount();

  // Second render has data in cache immediately, rendering without delay or placeholder
  const view2 = render(<AgentToolsView navigate={vi.fn()} />);
  expect(screen.getByText("Claude Code CLI v1.0.0")).toBeTruthy();
  expect(screen.getByRole("button", { name: "筛选" })).toBeTruthy();
  view2.unmount();
});
