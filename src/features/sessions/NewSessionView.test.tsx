import { viewState } from "../../hooks/useViewState";
import { NATIVE_RUNTIME } from "../agent-tools/RuntimeFields";
import { clearAgentToolsCache } from "../agent-tools/agentToolsCache";
import { clearRuntimeCatalog } from "../agent-tools/useAgentRuntime";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { runtimeFixture, toolStatus } from "../agent-tools/runtimeFixtures";
import NewSessionView from "./NewSessionView";
import { api } from "../../api";
import { open } from "@tauri-apps/plugin-dialog";
import type { PathProbe, ProjectCardData, ProjectDetailData } from "../../types";

const probeFixture: PathProbe = {raw: "/tmp/agents/mora", status: "ok", canonical_path: "/tmp/agents/mora", exists: true, git_state: "none", git_kind: null, project: null};

const mockToolStatus = {
  codex: toolStatus("Codex", { executable: "/usr/local/bin/codex", version: "0.1.0" }),
  claude_code: toolStatus("Claude Code", { executable: "/usr/local/bin/claude", version: "1.0.0" }),
  pi: toolStatus("Pi", { executable: "/usr/local/bin/pi", version: "0.2.0" }),
  antigravity: toolStatus("Antigravity", { executable: "/usr/local/bin/agy", version: "2.0.0", desktop_app: "Antigravity" }),
  workbuddy: toolStatus("WorkBuddy", { desktop_app: "WorkBuddy" }),
  qoder: toolStatus("Qoder"),
  dsh: toolStatus("DSH"),
  zcode: toolStatus("ZCode", { desktop_app: "ZCode" }),
};

vi.mock("../../api", () => ({
  api: {
    listScheduleTemplates: vi.fn(), getPackageDetail: vi.fn(), listSkills: vi.fn(),
    listProjectCards: vi.fn(),
    getProjectDetail: vi.fn(),
    getToolStatus: vi.fn(),
    waitForStartupToolDetection: vi.fn(),
    getToolRuntimeSettings: vi.fn(),
    refreshToolRuntimeOptions: vi.fn(),
    getDefaultTool: vi.fn(),
    previewNewSession: vi.fn(),
    launchEmbeddedNew: vi.fn(), launchExternalNew: vi.fn(),
    listRecentWorkspacePaths: vi.fn(),

    addProjectPath: vi.fn(),
    probeWorkspacePath: vi.fn().mockResolvedValue(null),
  },
}));

vi.mock("@tauri-apps/plugin-dialog", () => ({
  open: vi.fn().mockResolvedValue(null),
}));

const moraProject: ProjectCardData = {
  id: "mora-project", name: "Mora", name_customized: false, visibility: "normal",
  kind: "single_directory", is_agent: true, default_session_directory: "/tmp/agents/mora", path_count: 1, missing_path_count: 0,
  workstream_count: 0, session_count: 0, representative_paths: ["/tmp/agents/mora"],
  search_paths: ["/tmp/agents/mora"], last_activity_at: null, created_at: "", updated_at: "",
};

const launchPreview: import("../../types").CwdResolution = {
  source: "explicit",
  cwd: "/tmp/agents/mora",
  fallback: false,
  note: null,
};

beforeEach(() => {
  vi.mocked(api.getProjectDetail).mockReset().mockRejectedValue(new Error("无项目详情测试数据"));
  viewState.clear();
  localStorage.clear();
  clearRuntimeCatalog();
  clearAgentToolsCache();
  vi.mocked(api.waitForStartupToolDetection).mockReset().mockResolvedValue(undefined);
  vi.mocked(api.getToolRuntimeSettings).mockReset().mockImplementation(async (agent) => runtimeFixture(agent));
  vi.mocked(api.refreshToolRuntimeOptions).mockReset().mockRejectedValue(new Error("catalog unavailable"));
  vi.mocked(open).mockReset().mockResolvedValue(null);
  vi.mocked(api.addProjectPath).mockReset();
  vi.mocked(api.launchEmbeddedNew).mockReset();
  vi.mocked(api.launchExternalNew).mockReset();
  vi.mocked(api.probeWorkspacePath).mockReset().mockResolvedValue(probeFixture);
  vi.mocked(api.listProjectCards).mockReset().mockResolvedValue([moraProject]);
  vi.mocked(api.getToolStatus).mockReset().mockResolvedValue(mockToolStatus);
  vi.mocked(api.getDefaultTool).mockReset().mockResolvedValue("codex");
  vi.mocked(api.listRecentWorkspacePaths).mockReset().mockResolvedValue([
    {
      path: "/repo/existing-1",
      known: true,
      exists: true,
      project_name: "Project 1",
      git_state: null,
      git_kind: null,
      last_used_at: null,
    },
  ]);

  vi.mocked(api.previewNewSession).mockReset().mockImplementation(async (_agent, cwd) => ({
    ...launchPreview,
    cwd: cwd ?? "/tmp/agents/mora",
  }));
});

afterEach(cleanup);

it("keeps the first message editable while detecting tools on a new installation", async () => {
  let finishDetection!: () => void;
  vi.mocked(api.waitForStartupToolDetection).mockReturnValue(new Promise<void>(resolve => { finishDetection = resolve; }));
  vi.mocked(api.getToolStatus).mockResolvedValue({});
  render(<NewSessionView navigate={vi.fn()} />);

  await screen.findByText("正在检测可用的运行工具…");
  const input = screen.getByLabelText("首条消息");
  fireEvent.change(input, { target: { value: "检测期间输入的草稿" } });
  expect(screen.getByRole("button", { name: "发送" })).toHaveProperty("disabled", true);

  vi.mocked(api.getToolStatus).mockResolvedValue({ pi: mockToolStatus.pi });
  await act(async () => { finishDetection(); });
  await waitFor(() => expect(screen.getByRole("button", { name: "发送" })).toHaveProperty("disabled", false));
  expect(screen.getByLabelText("运行工具")).toHaveProperty("value", "pi");
  expect(input).toHaveProperty("value", "检测期间输入的草稿");
});

describe("New session optional first message", () => {
  it("opens the terminal without a prompt for whitespace-only input", async () => {
    vi.mocked(api.launchEmbeddedNew).mockResolvedValue({ terminal_id: "empty-terminal", launched_via: "embedded", command_line: "codex", note: "" });
    const navigate = vi.fn();
    render(<NewSessionView navigate={navigate} />);
    // 默认目录预备可能先于项目初始化完成；等待目标项目就绪后再提交。
    await waitFor(() => expect(screen.getByLabelText("所属项目")).toHaveProperty("value", moraProject.id));
    fireEvent.change(screen.getByLabelText("首条消息"), { target: { value: "  \n\t" } });
    const openTerminal = screen.getByRole("button", { name: "打开终端" });
    await waitFor(() => expect(openTerminal).toHaveProperty("disabled", false));
    fireEvent.click(openTerminal);
    await waitFor(() => expect(api.launchEmbeddedNew).toHaveBeenCalledWith("codex", "/tmp/agents/mora", undefined, NATIVE_RUNTIME));
    expect(navigate).toHaveBeenCalledWith({ view: "terminal", terminalId: "empty-terminal" });
  });

  it("opens an external terminal without a prompt and keeps the draft on a failed retry", async () => {
    vi.mocked(api.launchExternalNew)
      .mockResolvedValueOnce({ launched_via: "系统终端", command_line: "codex", note: "" })
      .mockRejectedValueOnce(new Error("无法启动外部终端"));
    const navigate = vi.fn();
    render(<NewSessionView navigate={navigate} />);
    await waitFor(() => expect(screen.getByLabelText("所属项目")).toHaveProperty("value", moraProject.id));
    const launch = async () => {
      fireEvent.click(screen.getByRole("button", { name: "更多操作" }));
      const item = screen.getByRole("menuitem", { name: "在外部终端中新建" });
      await waitFor(() => expect(item).toHaveProperty("disabled", false));
      await act(async () => { fireEvent.click(item); });
    };
    await launch();
    expect(api.launchExternalNew).toHaveBeenCalledWith("codex", "/tmp/agents/mora", undefined, NATIVE_RUNTIME);
    await waitFor(() => expect(screen.getByLabelText("首条消息")).toHaveProperty("disabled", false));
    fireEvent.change(screen.getByLabelText("首条消息"), { target: { value: "保留草稿" } });
    await launch();
    expect(api.launchExternalNew).toHaveBeenLastCalledWith("codex", "/tmp/agents/mora", "保留草稿", NATIVE_RUNTIME);
    expect((await screen.findByRole("alert")).textContent).toContain("无法启动外部终端");
    expect(screen.getByLabelText("首条消息")).toHaveProperty("value", "保留草稿");
    expect(api.launchEmbeddedNew).not.toHaveBeenCalled();
    expect(navigate).not.toHaveBeenCalled();
  });

  it("首条消息按启动目录选择技能或模板，插入后保留可编辑的项目草稿", async () => {
    vi.mocked(api.getProjectDetail).mockResolvedValue({
      workspace_paths: [{ id: "cwd", canonical_path: launchPreview.cwd, exists: true }],
    } as ProjectDetailData);
    vi.mocked(api.listScheduleTemplates).mockResolvedValue([
      { id: "t", definition: { name: "检查", description: "检查仓库", frequency: null } },
    ]);
    vi.mocked(api.listSkills).mockResolvedValue({ locations: [], resources: [], warnings: [] });
    vi.mocked(api.getPackageDetail).mockResolvedValue(null);
    const view = render(<NewSessionView navigate={vi.fn()} />);
    await waitFor(() => expect(screen.getByRole("button", { name: "打开终端" })).toHaveProperty("disabled", false));
    const input = screen.getByLabelText("首条消息");
    fireEvent.change(input, { target: { value: "/检" } });
    fireEvent.keyDown(input, { key: "Enter" });
    await screen.findByRole("option", { name: /检查/ });
    expect(api.listSkills).toHaveBeenCalledWith({ project_id: moraProject.id, workspace_path_id: "cwd" });
    fireEvent.keyDown(input, { key: "Enter" });
    fireEvent.keyDown(input, { key: "Enter", repeat: true });
    expect(input).toHaveProperty("value", "检查仓库");
    expect(api.launchEmbeddedNew).not.toHaveBeenCalled();
    view.unmount();
    render(<NewSessionView navigate={vi.fn()} />);
    await waitFor(() => expect(screen.getByLabelText("首条消息")).toHaveProperty("value", "检查仓库"));
  });

  it("passes a long first message intact to the backend file transport", async () => {
    vi.mocked(api.launchEmbeddedNew).mockResolvedValue({ terminal_id: "long-terminal", launched_via: "embedded", command_line: "codex", note: "" });
    render(<NewSessionView navigate={vi.fn()} />);
    const input = screen.getByLabelText("首条消息");
    const message = "中".repeat(1998) + "😀!";
    fireEvent.change(input, { target: { value: message } });
    await waitFor(() => expect(screen.getByRole("button", { name: "发送" })).toHaveProperty("disabled", false));
    expect(input).toHaveProperty("value", message);
    fireEvent.keyDown(input, { key: "Enter" });
    await waitFor(() => expect(api.launchEmbeddedNew).toHaveBeenCalledWith("codex", "/tmp/agents/mora", message, NATIVE_RUNTIME));
  });

  it("allows blank Enter launch without submitting composition and avoids duplicate launches while pending", async () => {
    let complete!: (result: Awaited<ReturnType<typeof api.launchEmbeddedNew>>) => void;
    vi.mocked(api.launchEmbeddedNew).mockReturnValue(new Promise(resolve => { complete = resolve; }));
    const navigate = vi.fn();
    render(<NewSessionView navigate={navigate} />);
    await waitFor(() => expect(screen.getByRole("button", { name: "打开终端" })).toHaveProperty("disabled", false));
    const input = screen.getByLabelText("首条消息");
    fireEvent.keyDown(input, { key: "Enter", isComposing: true });
    fireEvent.keyDown(input, { key: "Enter", keyCode: 229 });
    fireEvent.keyDown(input, { key: "Enter", shiftKey: true });
    expect(api.launchEmbeddedNew).not.toHaveBeenCalled();
    fireEvent.keyDown(input, { key: "Enter" });
    fireEvent.keyDown(input, { key: "Enter" });
    expect(api.launchEmbeddedNew).toHaveBeenCalledTimes(1);
    expect(api.launchEmbeddedNew).toHaveBeenCalledWith("codex", "/tmp/agents/mora", undefined, NATIVE_RUNTIME);
    expect(navigate).not.toHaveBeenCalled();
    await act(async () => { complete({ terminal_id: "blank-new", launched_via: "embedded", command_line: "codex", note: "" }); });
    expect(navigate).toHaveBeenCalledTimes(1);
    expect(navigate).toHaveBeenLastCalledWith({ view: "terminal", terminalId: "blank-new" });
  });
});

describe("NewSessionView explicit agent resolution", () => {
  it("resolves explicitly specified agent over default agent and falls back when no agent is specified", async () => {
    const { unmount } = render(<NewSessionView navigate={vi.fn()} agent="claude_code" />);
    await waitFor(() => {
      expect(api.previewNewSession).toHaveBeenCalledWith("claude_code", "/tmp/agents/mora", NATIVE_RUNTIME);
    });
    expect((screen.getByLabelText("运行工具") as HTMLSelectElement).value).toBe("claude_code");
    unmount();

    // Fallback when nothing is remembered and no agent is specified.
    localStorage.clear();
    viewState.clear();
    render(<NewSessionView navigate={vi.fn()} />);
    await waitFor(() => {
      expect(api.previewNewSession).toHaveBeenCalledWith("codex", "/tmp/agents/mora", NATIVE_RUNTIME);
    });
    expect((screen.getByLabelText("运行工具") as HTMLSelectElement).value).toBe("codex");
  });

  it("keeps a manual AgentTool selection when the default AgentTool arrives late", async () => {
    let resolveDefault!: (agent: "codex") => void;
    vi.mocked(api.getDefaultTool).mockReturnValue(new Promise((resolve) => { resolveDefault = resolve; }));
    render(<NewSessionView navigate={vi.fn()} />);
    fireEvent.change(screen.getByLabelText("运行工具"), { target: { value: "claude_code" } });
    resolveDefault("codex");
    await waitFor(() => expect(api.previewNewSession).toHaveBeenLastCalledWith("claude_code", "/tmp/agents/mora", NATIVE_RUNTIME));
    expect((screen.getByLabelText("运行工具") as HTMLSelectElement).value).toBe("claude_code");
  });


});

it("probes the effective default directory once while directory selection initializes", async () => {
  let finishProbe!: (value: PathProbe) => void;
  vi.mocked(api.probeWorkspacePath).mockImplementation(() => new Promise((resolve) => { finishProbe = resolve; }));
  render(<NewSessionView navigate={vi.fn()} />);
  await waitFor(() => {
    expect((screen.getByLabelText("项目目录") as HTMLSelectElement).value).toBe("/tmp/agents/mora");
    expect(api.probeWorkspacePath).toHaveBeenCalledTimes(1);
  });
  await act(async () => { finishProbe(probeFixture); });
  expect(api.probeWorkspacePath).toHaveBeenCalledTimes(1);
});

describe("NewSessionView task and project selection", () => {
  const mockProjects = [
    {
      id: "p-1",
      name: "Project 1",
      name_customized: false, visibility: "normal" as const,
      kind: "git" as const,
      path_count: 1,
      missing_path_count: 0,
      workstream_count: 1,
      session_count: 5,
      representative_paths: ["/repo/project-1"],
      search_paths: ["/repo/project-1"],
      last_activity_at: null,
      updated_at: "2026-10-01T00:00:00Z",
    },
    moraProject,
  ];


  it("defaults to the preset archive even after a rename or project merge", async () => {
    const renamed = { ...moraProject, name: "我的聊天空间", name_customized: true, path_count: 2,
      search_paths: ["/tmp/agents/mora/another", "/tmp/agents/mora"] };
    vi.mocked(api.listProjectCards).mockResolvedValue([mockProjects[0], renamed]);
    render(<NewSessionView navigate={vi.fn()} />);
    const project = screen.getByLabelText("所属项目") as HTMLSelectElement;
    await waitFor(() => expect(project.value).toBe("mora-project"));
    expect(screen.queryByRole("option", { name: "无项目" })).toBeNull();
    expect((screen.getByLabelText("项目目录") as HTMLSelectElement).value).toBe("/tmp/agents/mora");
    await waitFor(() => expect(api.previewNewSession).toHaveBeenLastCalledWith("codex", "/tmp/agents/mora", NATIVE_RUNTIME));
    expect(api.addProjectPath).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole("button", { name: "所属项目：默认 · 我的聊天空间" }));
    expect(screen.queryByRole("button", { name: "无项目" })).toBeNull();
  });

  it("remembers a former storage path like any other project", async () => {
    const system: ProjectCardData = { ...mockProjects[0], kind: "single_directory",
      id: "noending-system", name: ".noending", default_session_directory: undefined,
      representative_paths: ["/store"], search_paths: ["/store"] };
    vi.mocked(api.listProjectCards).mockResolvedValue([system, moraProject]);
    render(<NewSessionView projectId={system.id} navigate={vi.fn()} />);
    await waitFor(() => expect(api.previewNewSession).toHaveBeenLastCalledWith("codex", "/store", NATIVE_RUNTIME));
    expect(screen.getByLabelText("所属项目")).toHaveProperty("value", system.id);
    cleanup();
    render(<NewSessionView navigate={vi.fn()} />);
    await waitFor(() => expect(screen.getByLabelText("所属项目")).toHaveProperty("value", system.id));
  });

  it("requires a project choice when the preset has been removed, even with a namesake", async () => {
    const namesake = { ...mockProjects[0], name: "Mora" };
    vi.mocked(api.listProjectCards).mockResolvedValue([namesake]);
    render(<NewSessionView navigate={vi.fn()} />);
    await screen.findByRole("option", { name: "Mora" });
    expect(screen.getByLabelText("所属项目")).toHaveProperty("value", "");
    expect(screen.getByRole("button", { name: "打开终端" })).toHaveProperty("disabled", true);
    expect(api.addProjectPath).not.toHaveBeenCalled();
    fireEvent.change(screen.getByLabelText("首条消息"), { target: { value: "保留这条草稿" } });
    fireEvent.change(screen.getByLabelText("所属项目"), { target: { value: namesake.id } });
    expect(screen.getByLabelText("首条消息")).toHaveProperty("value", "保留这条草稿");
    await waitFor(() => expect(api.previewNewSession).toHaveBeenCalledWith("codex", namesake.search_paths[0], NATIVE_RUNTIME));
  });

  it("defaults to the first project path and keeps the latest preview after switching paths", async () => {
    let resolveFirstPreview!: (resolution: typeof launchPreview) => void;
    const firstPreview = new Promise<typeof launchPreview>(resolve => { resolveFirstPreview = resolve; });
    vi.mocked(api.previewNewSession).mockImplementation(async (_agent, cwd) => {
      if (cwd === "/repo/main") return firstPreview;
      return {
        cwd: cwd ?? "/tmp/agents/mora",
        source: cwd ? "explicit" : "unresolved",
        note: cwd === "/repo/worktree-1" ? "使用第二个工作目录" : null,
        fallback: false,
      };
    });
    vi.mocked(api.listProjectCards).mockResolvedValue([
      moraProject,
      {
        id: "p-multi",
        name: "Multi Project",
        name_customized: false, visibility: "normal" as const,
        kind: "git" as const,
        path_count: 2,
        missing_path_count: 0,
        workstream_count: 0,
        session_count: 0,
        representative_paths: ["/repo/main", "/repo/worktree-1"],
        search_paths: ["/repo/main", "/repo/worktree-1"],
        last_activity_at: null,
        updated_at: "2026-10-01T00:00:00Z",
      },
    ]);
    render(<NewSessionView navigate={vi.fn()} />);

    const projectSelect = await screen.findByLabelText("所属项目");
    await screen.findByRole("option", { name: "Multi Project" });
    fireEvent.change(projectSelect, { target: { value: "p-multi" } });

    const dirSelect = (await screen.findByLabelText("项目目录")) as HTMLSelectElement;
    await waitFor(() => {
      expect(dirSelect.value).toBe("/repo/main");
      expect(api.previewNewSession).toHaveBeenCalledWith("codex", "/repo/main", NATIVE_RUNTIME);
    });
    expect(api.probeWorkspacePath).not.toHaveBeenCalledWith("/repo/main");

    fireEvent.change(dirSelect, { target: { value: "/repo/worktree-1" } });

    expect(await screen.findByText("使用第二个工作目录")).toBeTruthy();
    await act(async () => {
      resolveFirstPreview({ ...launchPreview, cwd: "/repo/main", fallback: true, note: "旧工作目录预览" });
    });
    expect(screen.queryByText("旧工作目录预览")).toBeNull();
    expect(screen.getByRole("button", { name: "打开终端" })).toHaveProperty("disabled", false);
  });

  it("selecting + 新项目 triggers folder dialog and registers project", async () => {
    vi.mocked(api.listProjectCards).mockResolvedValue(mockProjects);
    vi.mocked(open).mockResolvedValueOnce("/new/picked/repo");
    vi.mocked(api.addProjectPath).mockResolvedValueOnce({
      path: {
        id: "wp-new",
        canonical_path: "/new/picked/repo",
        project_id: "p-new",
        git_state: "detected",
        git_kind: "repo",
        exists: true,
      },
      project_id: "p-new",
      project_name: "picked",
    });

    render(<NewSessionView navigate={vi.fn()} />);
    const projectSelect = await screen.findByLabelText("所属项目");

    await act(async () => {
      fireEvent.change(projectSelect, { target: { value: "__new_project__" } });
    });

    await waitFor(() => {
      expect(open).toHaveBeenCalled();
      expect(api.addProjectPath).toHaveBeenCalledWith("/new/picked/repo");
    });
  });

  it("when created with projectId, defaults to that project even if named NoEnding Chat", async () => {
    vi.mocked(api.listProjectCards).mockResolvedValue([
      moraProject,
      { ...mockProjects[0], name: "NoEnding Chat", search_paths: ["/tmp/workspace"] },
    ]);
    render(<NewSessionView projectId="p-1" navigate={vi.fn()} />);
    await waitFor(() => {
      expect((screen.getByLabelText("所属项目") as HTMLSelectElement).value).toBe("p-1");
      expect(api.previewNewSession).toHaveBeenLastCalledWith("codex", "/tmp/workspace", NATIVE_RUNTIME);
    });
  });

  it("launches embedded and navigates to the standalone terminal view", async () => {
  vi.mocked(api.launchEmbeddedNew).mockResolvedValue({
    launched_via: "内嵌终端",
    command_line: "codex",
    note: "已在内嵌终端启动。",
    terminal_id: "t-new-1",
  });
  const navigate = vi.fn();

  render(<NewSessionView navigate={navigate} />);
  await waitFor(() => expect(api.previewNewSession).toHaveBeenCalled());
  fireEvent.change(screen.getByRole("textbox", { name: "首条消息" }), { target: { value: "请检查这段代码\n并修复问题" } });
  fireEvent.click(screen.getByRole("button", { name: "发送" }));

  await waitFor(() =>
    expect(api.launchEmbeddedNew).toHaveBeenCalledWith("codex", "/tmp/agents/mora", "请检查这段代码\n并修复问题", NATIVE_RUNTIME),
  );
  expect(navigate).toHaveBeenCalledWith({ view: "terminal", terminalId: "t-new-1" });
});

it("does not prepare another launch if the user leaves while startup fails", async () => {
  let rejectLaunch!: (reason: string) => void;
  vi.mocked(api.launchEmbeddedNew).mockReturnValue(new Promise((_resolve, reject) => { rejectLaunch = reject; }));
  const { unmount } = render(<NewSessionView navigate={vi.fn()} />);
  fireEvent.change(screen.getByLabelText("首条消息"), { target: { value: "开始任务" } });
  const send = screen.getByRole("button", { name: "发送" }) as HTMLButtonElement;
  await waitFor(() => expect(send.disabled).toBe(false));
  fireEvent.click(send);
  const prepareCount = vi.mocked(api.previewNewSession).mock.calls.length;
  unmount();
  await act(async () => { rejectLaunch("startup failed"); });
  expect(api.previewNewSession).toHaveBeenCalledTimes(prepareCount);
});

  it("remembers runtime per agent as soon as it changes without changing global overrides", async () => {
    vi.mocked(api.getToolRuntimeSettings).mockImplementation(async (agent) => ({
      ...runtimeFixture(agent),
      models: [{ id: "one-time-model", display_name: "One Time Model", provider: null, supported_efforts: ["low", "high"] }],
    }));
    vi.mocked(api.launchEmbeddedNew).mockResolvedValue({ terminal_id: "new-runtime", launched_via: "embedded", command_line: "test", note: "" });
    render(<NewSessionView navigate={vi.fn()} />);
    expect(screen.getByRole("heading", { name: "新建会话" })).toBeTruthy();

    const runtimeBtn = screen.getByRole("button", { name: "模型与推理设置" });
    await waitFor(() => expect(api.getToolRuntimeSettings).toHaveBeenCalled());
    expect(runtimeBtn.textContent).toContain("工具默认");
    expect(runtimeBtn.textContent).not.toContain("One Time Model");

    fireEvent.click(runtimeBtn);
    expect(await screen.findByRole("dialog", { name: "模型与推理设置" })).toBeTruthy();

    fireEvent.click(screen.getByText("模型"));
    expect(screen.getByRole("button", { name: "工具默认" })).toBeTruthy();
    fireEvent.click(await screen.findByRole("button", { name: "One Time Model" }));

    fireEvent.click(screen.getByText("推理等级"));
    expect(screen.getByRole("button", { name: "工具默认" })).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "high" }));

    expect(runtimeBtn.textContent).toContain("high");

    const expected = { model: "one-time-model", provider: null, effort: "high" };
    await waitFor(() => expect(api.previewNewSession).toHaveBeenCalledWith("codex", "/tmp/agents/mora", expected));

    // The choice survives a restart even though nothing was launched yet.
    cleanup();
    viewState.clear();
    render(<NewSessionView navigate={vi.fn()} />);
    await waitFor(() => expect(api.previewNewSession).toHaveBeenLastCalledWith("codex", "/tmp/agents/mora", expected));
    expect(screen.getByRole("button", { name: "模型与推理设置" }).textContent).toContain("high");

    fireEvent.change(screen.getByLabelText("首条消息"), { target: { value: "开始工作" } });
    await waitFor(() => expect((screen.getByRole("button", { name: "发送" }) as HTMLButtonElement).disabled).toBe(false));
    fireEvent.click(screen.getByRole("button", { name: "发送" }));
    await waitFor(() => expect(api.launchEmbeddedNew).toHaveBeenCalledWith("codex", "/tmp/agents/mora", "开始工作", expected));
    cleanup();
    viewState.clear();
    render(<NewSessionView navigate={vi.fn()} />);
    await waitFor(() => expect(api.previewNewSession).toHaveBeenLastCalledWith("codex", "/tmp/agents/mora", expected));
    expect(screen.getByRole("button", { name: "模型与推理设置" }).textContent).toContain("high");
    fireEvent.change(screen.getByLabelText("运行工具"), { target: { value: "pi" } });
    await waitFor(() => expect(api.previewNewSession).toHaveBeenLastCalledWith("pi", "/tmp/agents/mora", NATIVE_RUNTIME));
    fireEvent.change(screen.getByLabelText("运行工具"), { target: { value: "codex" } });
    await waitFor(() => expect(api.previewNewSession).toHaveBeenLastCalledWith("codex", "/tmp/agents/mora", expected));

    // The latest choice stays remembered even when its launch fails.
    fireEvent.click(screen.getByRole("button", { name: "模型与推理设置" }));
    fireEvent.click(screen.getByText("模型"));
    fireEvent.click(await screen.findByRole("button", { name: "工具默认" }));
    vi.mocked(api.launchEmbeddedNew).mockRejectedValue(new Error("launch failed"));
    fireEvent.change(screen.getByLabelText("首条消息"), { target: { value: "重试" } });
    await waitFor(() => expect(screen.getByRole("button", { name: "发送" })).not.toHaveProperty("disabled", true));
    fireEvent.click(screen.getByRole("button", { name: "发送" }));
    await screen.findByText(/launch failed/);
    cleanup();
    viewState.clear();
    render(<NewSessionView navigate={vi.fn()} />);
    await waitFor(() => expect(api.previewNewSession).toHaveBeenLastCalledWith("codex", "/tmp/agents/mora", NATIVE_RUNTIME));
  });

  it("offers only supported, detected, launch-enabled Agents", async () => {
    vi.mocked(api.getToolStatus).mockResolvedValue({
      ...mockToolStatus,
      codex: { ...mockToolStatus.codex, detected: false },
      pi: { ...mockToolStatus.pi, launch_enabled: false },
    });
    render(<NewSessionView navigate={vi.fn()} />);
    await waitFor(() => expect((screen.getByLabelText("运行工具") as HTMLSelectElement).value).toBe("claude_code"));
    expect(screen.queryByRole("option", { name: "Codex" })).toBeNull();
    expect(screen.queryByRole("option", { name: "Pi" })).toBeNull();
    const names = within(screen.getByLabelText("运行工具")).getAllByRole("option").map(option => option.textContent);
    expect(names).toEqual(["Claude Code", "Antigravity"]);
  });

  it("clears one-time parameters on an agent switch", async () => {
    vi.mocked(api.getToolRuntimeSettings).mockImplementation(async (agent) => ({
      ...runtimeFixture(agent),
      models: [{ id: "codex-only", display_name: "Codex Only", provider: null, supported_efforts: ["low", "high"] }],
    }));
    render(<NewSessionView navigate={vi.fn()} />);

    fireEvent.click(screen.getByRole("button", { name: "模型与推理设置" }));
    fireEvent.click(screen.getByText("模型"));
    fireEvent.click(await screen.findByRole("button", { name: "Codex Only" }));

    await waitFor(() => expect(api.previewNewSession).toHaveBeenCalledWith("codex", "/tmp/agents/mora", { model: "codex-only", provider: null, effort: null }));

    fireEvent.change(screen.getByLabelText("运行工具"), { target: { value: "pi" } });
    await waitFor(() => expect(api.previewNewSession).toHaveBeenLastCalledWith("pi", "/tmp/agents/mora", NATIVE_RUNTIME));
  });

  /** 提示长在输入区里，并且被输入框的 aria-describedby 引用——否则读屏用户只遇到一个
   *  永不启用的发送按钮。 */
  it("explains an unusable agent inside the composer and points at the agent page", async () => {
    const navigate = vi.fn();
    let finishDetection!: () => void;
    vi.mocked(api.waitForStartupToolDetection).mockReturnValue(new Promise<void>(resolve => { finishDetection = resolve; }));
    render(<NewSessionView navigate={navigate} />);
    fireEvent.change(screen.getByLabelText("首条消息"), { target: { value: "开始" } });
    await waitFor(() => expect(screen.getByRole("button", { name: "发送" })).toHaveProperty("disabled", false));
    vi.mocked(api.getToolStatus).mockResolvedValue(Object.fromEntries(
      Object.entries(mockToolStatus).map(([agent, entry]) => [agent, { ...entry, detected: false }]),
    ));
    await act(async () => { finishDetection(); });

    const notice = await screen.findByText("还没有检测到可用于终端对话的运行工具。安装后即可开始。");
    expect(notice.closest(".new-session-composer")).toBeTruthy();
    expect(screen.getByLabelText("首条消息").getAttribute("aria-describedby"))
      .toBe("new-session-agent-notice new-session-message-hint");
    expect(screen.getByLabelText("首条消息")).toHaveProperty("value", "开始");
    expect(screen.getByRole("button", { name: "发送" })).toHaveProperty("disabled", true);

    fireEvent.click(screen.getByRole("button", { name: "前往运行工具设置" }));
    expect(navigate).toHaveBeenCalledWith({ view: "agent-tools" });
  });
});

it("preselects the registered archive and keeps the shared project and directory controls", async () => {
  const directory = "/tmp/noending/agents/example";
  const archive = { id: "archive-project", name: "协调员", visibility: "normal" as const };
  vi.mocked(api.listProjectCards).mockResolvedValue([moraProject, {
    ...moraProject, default_session_directory: undefined, ...archive, kind: "single_directory", is_agent: true,
    representative_paths: ["/other"], search_paths: ["/other", directory],
  }]);
  const detail = {
    project: archive,
    agent: { workspace_path_id: "wp-archive" },
    workspace_paths: [
      { id: "wp-other", canonical_path: "/other", exists: true },
      { id: "wp-archive", canonical_path: directory, exists: true },
    ],
  } as ProjectDetailData;
  vi.mocked(api.getProjectDetail).mockImplementation(async id => {
    if (id !== archive.id) throw new Error("无项目详情测试数据");
    return detail;
  });
  vi.mocked(api.launchEmbeddedNew).mockResolvedValue({ terminal_id: "archive-terminal", note: "", command_line: "", launched_via: "embedded" });
  render(<NewSessionView projectId={archive.id} preferArchive navigate={vi.fn()} />);
  await waitFor(() => expect(api.previewNewSession).toHaveBeenLastCalledWith("codex", directory, NATIVE_RUNTIME));
  expect(screen.getByRole("heading", { name: "新建会话" })).toBeTruthy();
  expect(screen.getByLabelText("所属项目")).toHaveProperty("value", archive.id);
  expect(screen.getByLabelText("项目目录")).toHaveProperty("value", directory);
  fireEvent.change(screen.getByLabelText("项目目录"), { target: { value: "/other" } });
  await waitFor(() => expect(api.previewNewSession).toHaveBeenLastCalledWith("codex", "/other", NATIVE_RUNTIME));
  fireEvent.change(screen.getByLabelText("项目目录"), { target: { value: directory } });
  await waitFor(() => expect(screen.getByRole("button", { name: "打开终端" })).toHaveProperty("disabled", false));
  fireEvent.change(screen.getByLabelText("首条消息"), { target: { value: "核对交付" } });
  fireEvent.click(screen.getByRole("button", { name: "发送" }));
  expect(api.launchEmbeddedNew).toHaveBeenCalledWith("codex", directory, "核对交付", NATIVE_RUNTIME);

  cleanup();
  vi.mocked(api.getProjectDetail).mockResolvedValue({
    ...detail,
    workspace_paths: detail.workspace_paths.map(path => ({ ...path, exists: path.id !== "wp-archive" })),
  });
  render(<NewSessionView projectId={archive.id} preferArchive navigate={vi.fn()} />);
  await screen.findByText(/档案目录不可用/);
  expect(screen.getByLabelText("项目目录")).toHaveProperty("value", "/other");
  fireEvent.change(screen.getByLabelText("所属项目"), { target: { value: moraProject.id } });
  expect(screen.queryByText(/档案目录不可用/)).toBeNull();
  await waitFor(() => expect(api.previewNewSession).toHaveBeenLastCalledWith("codex", "/tmp/agents/mora", NATIVE_RUNTIME));
});

describe("NewSessionView saved choices and drafts", () => {
  const project: ProjectCardData = {
    ...moraProject, default_session_directory: undefined, is_agent: false, id: "repo", name: "代码项目", kind: "git",
    search_paths: ["/repo/main", "/repo/worktree"], representative_paths: ["/repo/main"],
  };

  async function chooseProjectAndDirectory() {
    await screen.findByRole("option", { name: "代码项目" });
    fireEvent.change(screen.getByLabelText("所属项目"), { target: { value: "repo" } });
    fireEvent.change(screen.getByLabelText("项目目录"), { target: { value: "/repo/worktree" } });
    await waitFor(() => expect(api.previewNewSession).toHaveBeenLastCalledWith("codex", "/repo/worktree", NATIVE_RUNTIME));
  }

  function restart(props: Partial<React.ComponentProps<typeof NewSessionView>> = {}) {
    cleanup();
    viewState.clear();
    render(<NewSessionView navigate={vi.fn()} {...props} />);
  }

  it("restores manual choices and project drafts, and remembers entry presets", async () => {
    vi.mocked(api.listProjectCards).mockResolvedValue([moraProject, project]);
    render(<NewSessionView navigate={vi.fn()} />);
    await chooseProjectAndDirectory();
    fireEvent.change(screen.getByLabelText("运行工具"), { target: { value: "pi" } });
    fireEvent.change(screen.getByLabelText("首条消息"), { target: { value: "代码草稿\n保留换行" } });
    await waitFor(() => expect(api.previewNewSession).toHaveBeenLastCalledWith("pi", "/repo/worktree", NATIVE_RUNTIME));

    restart();
    await waitFor(() => expect(api.previewNewSession).toHaveBeenLastCalledWith("pi", "/repo/worktree", NATIVE_RUNTIME));
    expect(screen.getByLabelText("首条消息")).toHaveProperty("value", "代码草稿\n保留换行");

    restart({ projectId: "mora-project", agent: "claude_code" });
    await waitFor(() => expect(api.previewNewSession).toHaveBeenLastCalledWith("claude_code", "/tmp/agents/mora", NATIVE_RUNTIME));
    expect(screen.getByLabelText("首条消息")).toHaveProperty("value", "");
    fireEvent.change(screen.getByLabelText("首条消息"), { target: { value: "聊天草稿" } });

    // Project and agent tool presets become the choices remembered without a preset.
    restart();
    await waitFor(() => expect(api.previewNewSession).toHaveBeenLastCalledWith("claude_code", "/tmp/agents/mora", NATIVE_RUNTIME));
    expect(screen.getByLabelText("所属项目")).toHaveProperty("value", "mora-project");
    expect(screen.getByLabelText("运行工具")).toHaveProperty("value", "claude_code");
    expect(screen.getByLabelText("首条消息")).toHaveProperty("value", "聊天草稿");

    await act(async () => { fireEvent.change(screen.getByLabelText("所属项目"), { target: { value: "repo" } }); });
    expect(screen.getByLabelText("项目目录")).toHaveProperty("value", "/repo/worktree");
    expect(screen.getByLabelText("首条消息")).toHaveProperty("value", "代码草稿\n保留换行");
  });

  it("falls back when saved choices become unavailable", async () => {
    vi.mocked(api.listProjectCards).mockResolvedValue([moraProject, project]);
    render(<NewSessionView navigate={vi.fn()} />);
    await chooseProjectAndDirectory();
    fireEvent.change(screen.getByLabelText("运行工具"), { target: { value: "pi" } });

    vi.mocked(api.listProjectCards).mockResolvedValue([moraProject, { ...project, search_paths: ["/repo/main"] }]);
    vi.mocked(api.getToolStatus).mockResolvedValue({ ...mockToolStatus, pi: { ...mockToolStatus.pi, launch_enabled: false } });
    vi.mocked(api.getDefaultTool).mockResolvedValue("claude_code");
    restart();
    await waitFor(() => expect(api.previewNewSession).toHaveBeenLastCalledWith("claude_code", "/repo/main", NATIVE_RUNTIME));

    vi.mocked(api.listProjectCards).mockResolvedValue([moraProject, { ...project, visibility: "archived" }]);
    restart();
    await waitFor(() => expect(api.previewNewSession).toHaveBeenLastCalledWith("claude_code", "/tmp/agents/mora", NATIVE_RUNTIME));
    expect(screen.queryByRole("option", { name: "代码项目" })).toBeNull();
  });

  it("preserves the draft on launch failure and clears it after a successful launch even after leaving", async () => {
    vi.mocked(api.launchEmbeddedNew).mockRejectedValueOnce(new Error("launch failed"));
    render(<NewSessionView navigate={vi.fn()} />);
    await waitFor(() => expect(api.previewNewSession).toHaveBeenCalled());
    fireEvent.change(screen.getByLabelText("首条消息"), { target: { value: "待发送内容" } });
    fireEvent.click(screen.getByRole("button", { name: "发送" }));
    await screen.findByText("启动失败：Error: launch failed");

    restart();
    await waitFor(() => expect(screen.getByRole("button", { name: "发送" })).toHaveProperty("disabled", false));
    expect(screen.getByLabelText("首条消息")).toHaveProperty("value", "待发送内容");
    let finish!: (result: Awaited<ReturnType<typeof api.launchEmbeddedNew>>) => void;
    vi.mocked(api.launchEmbeddedNew).mockReturnValue(new Promise(resolve => { finish = resolve; }));
    fireEvent.click(screen.getByRole("button", { name: "发送" }));
    cleanup();
    await act(async () => { finish({ terminal_id: "done", note: "", command_line: "", launched_via: "embedded" }); });
    viewState.clear();
    render(<NewSessionView navigate={vi.fn()} />);
    await waitFor(() => expect(screen.getByLabelText("所属项目")).toHaveProperty("value", "mora-project"));
    expect(screen.getByLabelText("首条消息")).toHaveProperty("value", "");
  });

  it("does not erase a newer project draft when a previous page's launch finishes late", async () => {
    let finish!: (result: Awaited<ReturnType<typeof api.launchEmbeddedNew>>) => void;
    vi.mocked(api.launchEmbeddedNew).mockReturnValue(new Promise(resolve => { finish = resolve; }));
    const navigate = vi.fn();
    const old = render(<NewSessionView navigate={navigate} />);
    await waitFor(() => expect(screen.getByLabelText("所属项目")).toHaveProperty("value", moraProject.id));
    await waitFor(() => expect(screen.getByRole("button", { name: "打开终端" })).toHaveProperty("disabled", false));
    fireEvent.change(screen.getByLabelText("首条消息"), { target: { value: "旧页启动消息" } });
    fireEvent.click(screen.getByRole("button", { name: "发送" }));
    expect(api.launchEmbeddedNew).toHaveBeenCalledWith("codex", "/tmp/agents/mora", "旧页启动消息", NATIVE_RUNTIME);
    old.unmount();
    const newer = render(<NewSessionView navigate={vi.fn()} />);
    await waitFor(() => expect(screen.getByLabelText("所属项目")).toHaveProperty("value", moraProject.id));
    fireEvent.change(screen.getByLabelText("首条消息"), { target: { value: "新页尚未发送的草稿" } });
    await act(async () => { finish({ terminal_id: "late-terminal", note: "", command_line: "", launched_via: "embedded" }); });
    expect(navigate).not.toHaveBeenCalled();
    expect(screen.getByLabelText("首条消息")).toHaveProperty("value", "新页尚未发送的草稿");
    newer.unmount();
    render(<NewSessionView navigate={vi.fn()} />);
    await waitFor(() => expect(screen.getByLabelText("所属项目")).toHaveProperty("value", moraProject.id));
    expect(screen.getByLabelText("首条消息")).toHaveProperty("value", "新页尚未发送的草稿");
  });

  it("preserves text entered before project loading completes", async () => {
    let loadProjects!: (projects: ProjectCardData[]) => void;
    vi.mocked(api.listProjectCards).mockReturnValueOnce(new Promise(resolve => { loadProjects = resolve; }));
    render(<NewSessionView navigate={vi.fn()} />);
    fireEvent.change(screen.getByLabelText("首条消息"), { target: { value: "加载期间的草稿" } });
    await act(async () => { loadProjects([moraProject]); });
    expect(screen.getByLabelText("首条消息")).toHaveProperty("value", "加载期间的草稿");
    restart();
    await waitFor(() => expect(screen.getByLabelText("所属项目")).toHaveProperty("value", "mora-project"));
    expect(screen.getByLabelText("首条消息")).toHaveProperty("value", "加载期间的草稿");
  });
});


it("falls back from an all-missing preset project and offers valid project choices", async () => {
  const otherChatProj: ProjectCardData = { ...moraProject, default_session_directory: undefined, is_agent: false, id: "agent-chat", kind: "directory_group", name: "WorkBuddy Chat", purpose: "chat", search_paths: ["/tmp/workbuddy-chat"], representative_paths: ["/tmp/workbuddy-chat"] };
  const missingProj: ProjectCardData = { ...moraProject, default_session_directory: undefined, id: "missing", name: "丢失项目", missing_path_count: 1 };
  const noEndingChatProj: ProjectCardData = { ...otherChatProj, id: "noending-chat", name: "NoEnding Chat", kind: "single_directory", purpose: null, search_paths: ["/tmp/workspace"], representative_paths: ["/tmp/workspace"] };
  vi.mocked(api.listProjectCards).mockResolvedValue([otherChatProj, missingProj, moraProject, noEndingChatProj]);
  render(<NewSessionView navigate={vi.fn()} projectId={missingProj.id} />);
  await screen.findByRole("option", { name: "Mora" });
  expect(screen.getByRole("option", { name: "NoEnding Chat" })).toBeTruthy();
  expect(screen.getByRole("option", { name: "WorkBuddy Chat" })).toBeTruthy();
  expect(screen.queryByRole("option", { name: "丢失项目" })).toBeNull();
  expect(screen.getByLabelText<HTMLSelectElement>("所属项目").value).toBe(moraProject.id);
});
