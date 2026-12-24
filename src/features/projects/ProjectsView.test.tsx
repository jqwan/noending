import { createMemory } from "../../mobile/MobileApp";
import { createMobileApi } from "../../mobile/api";
import { LinkedProvider } from "../workspaces/linked";
import { EVT_TERMINAL_ACTIVITY } from "../../app/routes";
import { invalidateTargets, removedTargets } from "../../app/removedTargets";
import { clearReadResources } from "../../hooks/readResource";
import { viewState } from "../../hooks/useViewState";

import { act, cleanup, fireEvent, render, screen, within, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import ProjectsView, { clearProjectCardsCache } from "./ProjectsView";
import { api } from "../../api";
import { open } from "@tauri-apps/plugin-dialog";
import type { ProjectCardData } from "../../types";

vi.mock("../../api", () => ({
  api: { matchObjects: vi.fn().mockResolvedValue([]),
    terminalList: vi.fn().mockResolvedValue([]), listSessions: vi.fn().mockResolvedValue([]),
    listProjectCards: vi.fn(), listAgentBoardProfiles: vi.fn(),
    getProjectDetail: vi.fn(),
    addProjectPath: vi.fn(),
    archiveProject: vi.fn(),
    restoreProject: vi.fn(),
    projectDeletionImpact: vi.fn(),
    deleteProjectsPermanently: vi.fn(),
    createAgentProfile: vi.fn(),
    listAgentTemplates: vi.fn(),
  },
}));

vi.mock("@tauri-apps/plugin-dialog", () => ({
  open: vi.fn().mockResolvedValue(null),
}));

const navigate = vi.fn();

beforeEach(() => {
  Object.values(removedTargets).forEach(ids => ids.clear());
  navigate.mockReset();
  vi.mocked(open).mockReset().mockResolvedValue(null);
  vi.mocked(api.addProjectPath).mockReset();
  vi.mocked(api.archiveProject).mockReset();
  vi.mocked(api.restoreProject).mockReset();
  vi.mocked(api.projectDeletionImpact).mockReset().mockResolvedValue({ revision:"v1", delete_tasks:[], unlink_tasks:[] });
  vi.mocked(api.deleteProjectsPermanently).mockReset();
  vi.mocked(api.createAgentProfile).mockReset();
  vi.mocked(api.listAgentTemplates).mockReset().mockResolvedValue({ templates: [], unreadable_templates: [] });
  vi.mocked(api.matchObjects).mockReset().mockResolvedValue([]);
  clearReadResources();
  vi.mocked(api.listAgentBoardProfiles).mockResolvedValue([]);
  clearProjectCardsCache();
  viewState.clear(); localStorage.clear();
  vi.mocked(api.listProjectCards).mockReset();
  vi.mocked(api.getProjectDetail).mockReset();
});

afterEach(cleanup);

function card(over: Partial<ProjectCardData> = {}): ProjectCardData {
  return {
    id: "p-1",
    name: "NoEnding",
    name_customized: false, visibility: "normal",
    kind: "git",
    path_count: 2,
    missing_path_count: 0,
    workstream_count: 3,
    session_count: 18,
    representative_paths: ["/Users/me/code/noending"],
    search_paths: ["/Users/me/code/noending"],
    last_activity_at: "2026-09-20T10:00:00Z",
    updated_at: "2026-09-20T09:00:00Z",
    ...over,
  };
}

describe("Projects Board", () => {
  it("filters agents by live session bindings without reloading all sessions on every activity", async () => {
    vi.mocked(api.listProjectCards).mockResolvedValue([
      card({ id: "a", name: "开发", is_agent: true }), card({ id: "b", name: "复核", is_agent: true }),
    ]);
    const terminal = { terminal_id: "t", session_id: "s", live: true, identity_revision: 1,
      session_title: null, agent: "codex" as const, cwd: null, created_at: "", exit_code: null };
    vi.mocked(api.terminalList).mockReset().mockResolvedValueOnce([terminal]).mockResolvedValueOnce([{ ...terminal }])
      .mockResolvedValue([]);
    vi.mocked(api.listSessions).mockReset().mockResolvedValue([{ id: "s", project_id: "a", workspace_path_id: "w",
      agent: "codex", title: null, cwd: null, root_native_session_id: "native", archived_at: null, started_at: null,
      last_activity_at: null, last_conversation_at: null, source_kind: "test", latest_message_seq: 0 }]);
    render(<ProjectsView navigate={navigate} agentOnly />);
    await screen.findByText("复核");
    expect(api.listSessions).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole("button", { name: "筛选" }));
    fireEvent.click(screen.getByRole("menuitemcheckbox", { name: "运行中" }));
    await screen.findByText("开发");
    await waitFor(() => expect(screen.queryByText("复核")).toBeNull());
    act(() => { window.dispatchEvent(new Event(EVT_TERMINAL_ACTIVITY)); });
    await waitFor(() => expect(api.terminalList).toHaveBeenCalledTimes(2));
    expect(api.listSessions).toHaveBeenCalledTimes(1);
    act(() => { window.dispatchEvent(new Event(EVT_TERMINAL_ACTIVITY)); });
    await screen.findByText("没有匹配的智能体");
  });

  it("keeps agent projects exclusively on the agent board in both views", async () => {
    const role = card({ id: "role-project", name: "Ned", is_agent: true });
    vi.mocked(api.listProjectCards).mockResolvedValue([role, card()]);
    const unfiltered = render(<ProjectsView navigate={navigate} />);
    expect(await screen.findByText("NoEnding")).toBeTruthy();
    expect(api.getProjectDetail).not.toHaveBeenCalled();
    for (const view of ["卡片视图", "列表视图"]) {
      fireEvent.click(screen.getByRole("button", { name: view }));
      expect(screen.queryByText("Ned")).toBeNull();
      expect(screen.getByText("共 1 项")).toBeTruthy();
      fireEvent.click(screen.getByText("NoEnding"));
      expect(navigate).toHaveBeenLastCalledWith({ view: "project", projectId: "p-1", initialTitle: "NoEnding" });
    }
    unfiltered.unmount();

    render(<ProjectsView navigate={navigate} agentOnly />);
    expect(await screen.findByRole("heading", { name: "智能体" })).toBeTruthy();
    expect(screen.queryByRole("button", { name: "打开 Ned" })).toBeNull();
    fireEvent.click(await screen.findByRole("button", { name: /^Ned/ }));
    expect(screen.queryByText("NoEnding")).toBeNull();
    expect(navigate).toHaveBeenLastCalledWith({ view: "project", projectId: role.id, initialTitle: role.name, fromAgents: true });
    for (const view of ["卡片视图", "列表视图"]) {
      fireEvent.click(screen.getByRole("button", { name: view }));
      fireEvent.click(screen.getByRole("button", { name: "新建会话" }));
      expect(navigate).toHaveBeenLastCalledWith({ view: "new-session", projectId: role.id, preferArchive: true });
    }
  });

  it("filters agents by name and ignores old project filters", async () => {
    viewState.set("agents.kindFilter", "directory_group");
    viewState.set("agents.filter", "missing");
    viewState.set("agents.sort", "paths");
    vi.mocked(api.listProjectCards).mockResolvedValue([
      card({ id: "one", name: "验收员", is_agent: true }), card({ id: "two", name: "记录员", is_agent: true }),
    ]);
    vi.mocked(api.listAgentBoardProfiles).mockResolvedValue([
      { id: "archive-a", project_id: "one", warning: null },
      { id: "archive-b", project_id: "two", warning: null },
    ]);
    render(<ProjectsView navigate={navigate} agentOnly />);
    await screen.findByText("验收员");
    expect(screen.getByText("共 2 项")).toBeTruthy();
    vi.mocked(api.matchObjects).mockResolvedValue(["one"]);
    fireEvent.change(screen.getByRole("textbox", { name: "搜索智能体" }), { target: { value: "验收" } });
    expect(await screen.findByText("验收员")).toBeTruthy();
    expect(screen.queryByText("记录员")).toBeNull();
  });

  it("creates agents with an editable template copy or a blank guide", async () => {
    vi.mocked(api.listProjectCards).mockResolvedValue([]);
    vi.mocked(api.listAgentTemplates).mockResolvedValue({
      templates: [{ id: "review", revision: "v1", name: "验收模板", documents: { agents: "先读验收清单" } }],
      unreadable_templates: [],
    });
    const stamp = "2026-11-19T00:00:00Z";
    const project = { id: "role-project", name: "评审员", visibility: "normal" as const, git_id: null, name_customized: true, created_at: stamp, updated_at: stamp };
    vi.mocked(api.createAgentProfile).mockResolvedValue(project);
    render(<ProjectsView navigate={navigate} agentOnly />);
    fireEvent.click(screen.getByRole("button", { name: "新建智能体" }));
    fireEvent.change(screen.getByRole("textbox", { name: /名称/ }), { target: { value: project.name } });
    const guide = screen.getByRole("textbox", { name: /运行指南/ });
    fireEvent.click(screen.getByRole("button", { name: "选择运行指南模板" }));
    const picker = within(screen.getByRole("dialog", { name: "选择运行指南模板" }));
    fireEvent.click(await picker.findByRole("radio", { name: "验收模板" }));
    expect(picker.getByText("先读验收清单")).toBeTruthy();
    expect(guide).toHaveProperty("value", "");
    fireEvent.click(picker.getByRole("button", { name: "填入草稿" }));
    expect(guide).toHaveProperty("value", "先读验收清单");
    expect(api.createAgentProfile).not.toHaveBeenCalled();
    fireEvent.change(guide, { target: { value: "先读本次验收清单" } });
    fireEvent.click(screen.getByRole("button", { name: "创建智能体" }));
    await waitFor(() => expect(navigate).toHaveBeenCalledWith({ view: "project", projectId: project.id, initialTitle: project.name, fromAgents: true }));
    expect(api.createAgentProfile).toHaveBeenCalledWith({ name: project.name, agents: "先读本次验收清单" });

    const second = { ...project, id: "empty-project", name: "空档案" };
    vi.mocked(api.createAgentProfile).mockResolvedValue(second);
    fireEvent.click(screen.getByRole("button", { name: "新建智能体" }));
    expect(screen.getByRole("textbox", { name: /运行指南/ })).toHaveProperty("value", "");
    fireEvent.change(screen.getByRole("textbox", { name: "名称" }), { target: { value: second.name } });
    fireEvent.click(screen.getByRole("button", { name: "创建智能体" }));
    await waitFor(() => expect(navigate).toHaveBeenLastCalledWith({ view: "project", projectId: second.id, initialTitle: second.name, fromAgents: true }));
    expect(api.createAgentProfile).toHaveBeenLastCalledWith({ name: second.name });
  });

  it("bulk-deletes only eligible agent projects regardless of the board search", async () => {
    vi.mocked(api.listProjectCards).mockResolvedValue([
      card({ id: "eligible", name: "可删除智能体", visibility: "archived", is_agent: true, session_count: 0, workstream_count: 0 }),
      card({ id: "linked", name: "有任务的智能体", visibility: "archived", is_agent: true, session_count: 0, workstream_count: 1 }),
      card({ id: "occupied", name: "有会话的智能体", visibility: "archived", is_agent: true, session_count: 1 }),
      card({ id: "regular", name: "普通归档项目", visibility: "archived", session_count: 0 }),
    ]);
    vi.mocked(api.deleteProjectsPermanently).mockResolvedValue({ warnings: [] });
    vi.mocked(api.matchObjects).mockResolvedValue(["occupied"]);
    render(<ProjectsView navigate={navigate} agentOnly scope="archived" />);
    expect(await screen.findByText("可删除智能体")).toBeTruthy();
    expect(within(screen.getByText("有任务的智能体").closest("article")!).getByRole("button",{name:"永久删除项目"})).toHaveProperty("disabled", false);
    expect(screen.queryByText("普通归档项目")).toBeNull();
    vi.mocked(api.matchObjects).mockResolvedValue(["one"]);
    fireEvent.change(screen.getByRole("textbox", { name: "搜索智能体" }), { target: { value: "有会话" } });
    await waitFor(() => expect(screen.queryByText("可删除智能体")).toBeNull());
    fireEvent.click(screen.getByRole("button", { name: "删除全部" }));
    expect(screen.getByText(/档案目录及其中的文件也会永久删除/)).toBeTruthy();
    await screen.findByText("无关联任务。");
    await act(async () => { fireEvent.click(screen.getByRole("button", { name: "永久删除" })); });
    expect(vi.mocked(api.deleteProjectsPermanently).mock.calls).toEqual([[["eligible","linked"], {revision:"v1", delete_tasks:[], unlink_tasks:[]}, { view: "projects", scope: "archived", agentOnly: true }]]);
  });
  it("projects_search_matches_name_and_workspace_path", async () => {
    vi.mocked(api.listProjectCards).mockResolvedValue([
      card({
        id: "p-1",
        name: "NoEnding",
        representative_paths: ["/Users/me/code/noending"],
        search_paths: [
          "/Users/me/code/noending",
          "/Users/me/code/noending-docs",
          "/Users/me/worktrees/noending-ui",
        ],
      }),
      card({ id: "p-2", name: "My App", search_paths: ["/Users/me/dev/my-app"] }),
    ]);
    render(<ProjectsView navigate={navigate} />);
    await screen.findByText("My App");

    vi.mocked(api.matchObjects).mockResolvedValue(["p-1"]);
    const searchInput = screen.getByRole("textbox", { name: "搜索项目" });

    // Matches by name
    fireEvent.change(searchInput, { target: { value: "noending" } });
    expect(await screen.findByText("NoEnding")).toBeTruthy();
    expect(screen.queryByText("My App")).toBeNull();

    expect(api.matchObjects).toHaveBeenLastCalledWith("project", "noending", ["p-1", "p-2"]);

    // Matches by hidden search path
    fireEvent.change(searchInput, { target: { value: "worktrees/noending-ui" } });
    expect(await screen.findByText("NoEnding")).toBeTruthy();
    expect(screen.queryByText("My App")).toBeNull();
    expect(api.matchObjects).toHaveBeenLastCalledWith("project", "worktrees/noending-ui", ["p-1", "p-2"]);
  });

  it("warns only for total directory loss in either layout and filters all missing projects", async () => {
    vi.mocked(api.listProjectCards).mockResolvedValue([
      card({ id: "p-1", name: "Healthy", missing_path_count: 0 }),
      card({ id: "p-2", name: "Broken", missing_path_count: 1 }),
      card({ id: "p-3", name: "Unavailable", missing_path_count: 2 }),
      card({ id: "p-4", name: "Missing Single Directory", kind: "single_directory", path_count: 1, missing_path_count: 1 }),
    ]);
    render(<ProjectsView navigate={navigate} />);
    await screen.findByText("Healthy");
    for (const view of ["卡片视图", "列表视图"]) {
      fireEvent.click(screen.getByRole("button", { name: view }));
      const project = (name: string) => within(screen.getByText(name).closest("article")!);
      expect(project("Healthy").queryByText(/目录缺失/)).toBeNull();
      expect(project("Broken").queryByText(/目录缺失/)).toBeNull();
      expect(project("Unavailable").getByText("全部目录缺失")).toBeTruthy();
      expect(project("Missing Single Directory").getByText("全部目录缺失")).toBeTruthy();
    }

    fireEvent.click(screen.getByRole("button", { name: "筛选" }));
    fireEvent.click(screen.getByRole("menuitemcheckbox", { name: "有目录缺失" }));

    expect(screen.getByText("Broken")).toBeTruthy();
    expect(screen.getByText("Unavailable")).toBeTruthy();
    expect(screen.getByText("Missing Single Directory")).toBeTruthy();
    expect(screen.queryByText("Healthy")).toBeNull();
  });

  it("kind_filter_separates_git_single_directories_and_default_chats", async () => {
    vi.mocked(api.listProjectCards).mockResolvedValue([
      card({ id: "p-1", name: "Git Project", kind: "git", purpose: "chat" }),
      card({ id: "p-2", name: "Normal Directory", kind: "single_directory" }),
      card({ id: "p-3", name: "Renamed Chats", kind: "directory_group", purpose: "chat" }),
    ]);
    render(<ProjectsView navigate={navigate} />);
    await screen.findByText("Normal Directory");

    fireEvent.click(screen.getByRole("button", { name: "筛选" }));
    fireEvent.click(screen.getByRole("menuitemcheckbox", { name: "Git 项目" }));

    expect(screen.getByText("Git Project")).toBeTruthy();
    expect(screen.queryByText("Normal Directory")).toBeNull();
    expect(screen.queryByText("Renamed Chats")).toBeNull();

    fireEvent.click(screen.getByRole("menuitemcheckbox", { name: "Git 项目" }));
    fireEvent.click(screen.getByRole("menuitemcheckbox", { name: "单目录项目" }));
    expect(screen.getByText("Normal Directory")).toBeTruthy();
    expect(screen.queryByText("Git Project")).toBeNull();
    expect(screen.queryByText("Renamed Chats")).toBeNull();

    fireEvent.click(screen.getByRole("menuitemcheckbox", { name: "单目录项目" }));
    fireEvent.click(screen.getByRole("menuitemcheckbox", { name: "目录组项目" }));
    expect(screen.getByText("Renamed Chats")).toBeTruthy();
    expect(screen.queryByText("Git Project")).toBeNull();
    expect(screen.queryByText("Normal Directory")).toBeNull();
  });

  it("toggles between card and list view and restores the choice after a restart", async () => {
    vi.mocked(api.listProjectCards).mockResolvedValue([card()]);
    render(<ProjectsView navigate={navigate} />);
    await screen.findByText("NoEnding");

    expect(screen.getByRole("button", { name: "卡片视图" }).getAttribute("aria-pressed")).toBe("true");
    expect(screen.getByRole("button", { name: "列表视图" }).getAttribute("aria-pressed")).toBe("false");

    fireEvent.click(screen.getByRole("button", { name: "列表视图" }));
    expect(screen.getByRole("button", { name: "列表视图" }).getAttribute("aria-pressed")).toBe("true");
    expect(screen.getByRole("button", { name: "卡片视图" }).getAttribute("aria-pressed")).toBe("false");

    cleanup();
    viewState.clear();
    render(<ProjectsView navigate={navigate} />);
    await screen.findByText("NoEnding");
    expect(screen.getByRole("button", { name: "列表视图" }).getAttribute("aria-pressed")).toBe("true");
    expect(screen.getByRole("button", { name: "卡片视图" }).getAttribute("aria-pressed")).toBe("false");

    fireEvent.click(screen.getByRole("button", { name: "卡片视图" }));
    expect(screen.getByRole("button", { name: "卡片视图" }).getAttribute("aria-pressed")).toBe("true");
    expect(screen.getByRole("button", { name: "列表视图" }).getAttribute("aria-pressed")).toBe("false");
  });

  it("add_project_button_opens_picker_and_calls_add_project_path", async () => {
    vi.mocked(api.listProjectCards).mockResolvedValue([card()]);
    vi.mocked(open).mockResolvedValueOnce("/Users/me/code/new-project");
    vi.mocked(api.addProjectPath).mockResolvedValueOnce({
      path: {
        id: "p-new",
        canonical_path: "/Users/me/code/new-project",
        project_id: "proj-new",
        git_state: "detected",
        git_kind: "repo",
        exists: true,
      },
      project_id: "proj-new",
      project_name: "new-project",
    });

    render(<ProjectsView navigate={navigate} />);
    await screen.findByText("NoEnding");

    const addBtn = screen.getByRole("button", { name: "新增项目" });
    await act(async () => {
      fireEvent.click(addBtn);
    });

    expect(open).toHaveBeenCalledWith({
      directory: true,
      multiple: false,
      title: "选择项目目录",
    });

    await vi.waitFor(() => {
      expect(api.addProjectPath).toHaveBeenCalledWith("/Users/me/code/new-project");
    });
  });

  it("navigates to new-session with projectId in card and list view", async () => {
    vi.mocked(api.listProjectCards).mockResolvedValue([card({ id: "p-123" })]);
    render(<ProjectsView navigate={navigate} />);
    await screen.findByText("NoEnding");

    // Card view click
    fireEvent.click(screen.getByRole("button", { name: "新建会话" }));
    expect(navigate).toHaveBeenCalledWith({ view: "new-session", projectId: "p-123" });
    expect(navigate).not.toHaveBeenCalledWith({ view: "project", projectId: "p-123" });

    // Switch to list view
    fireEvent.click(screen.getByRole("button", { name: "列表视图" }));
    fireEvent.click(screen.getByRole("button", { name: "新建会话" }));
    expect(navigate).toHaveBeenCalledWith({ view: "new-session", projectId: "p-123" });
  });

  it("allows ordinary operations for former storage projects and keeps chat groups history-only", async () => {
    vi.mocked(api.listProjectCards).mockResolvedValue([
      card({ id: "p-agent", name: "Codex Chat", kind: "directory_group", purpose: "chat" }),
      card({ id: "noending-system", name: ".noending", kind: "single_directory" }),
    ]);
    render(<ProjectsView navigate={navigate} />);
    await screen.findByText(".noending");
    for (const mode of ["卡片视图", "列表视图"]) {
      fireEvent.click(screen.getByRole("button", { name: mode }));
      const system = within(screen.getByText(".noending").closest("article")!);
      expect(system.getByRole("button", { name: "归档项目" })).toBeTruthy();
      fireEvent.click(system.getByRole("button", { name: "新建会话" }));
      expect(navigate).toHaveBeenLastCalledWith({ view: "new-session", projectId: "noending-system" });
      const chat = within(screen.getByText("Codex Chat").closest("article")!);
      expect(chat.queryByRole("button", { name: "新建会话" })).toBeNull();
      expect(chat.getByRole("button", { name: "归档项目" })).toBeTruthy();
    }
  });

  it("archive moves the project to the archive scope and restoration brings it back", async () => {
    const active = card({ id: "p-active", name: "Active" });
    const archived = card({ id: "p-archived", name: "Archived", visibility: "archived" });
    vi.mocked(api.listProjectCards).mockResolvedValue([active, archived]);
    vi.mocked(api.archiveProject).mockResolvedValue({ id: active.id, name: active.name, git_id: null, visibility: "archived", name_customized: false, created_at: "", updated_at: "" });
    vi.mocked(api.restoreProject).mockResolvedValue({ id: archived.id, name: archived.name, git_id: null, visibility: "normal", name_customized: false, created_at: "", updated_at: "" });
    const { rerender } = render(<ProjectsView navigate={navigate} />);
    await screen.findByText("Active");
    expect(screen.queryByText("Archived")).toBeNull();
    vi.mocked(api.listProjectCards).mockResolvedValue([{ ...active, visibility: "archived" }, archived]);
    await act(async () => { fireEvent.click(screen.getByRole("button", { name: "归档项目" })); });
    expect(api.archiveProject).toHaveBeenCalledWith(active.id);
    await vi.waitFor(() => expect(screen.queryByText("Active")).toBeNull());
    fireEvent.click(screen.getByRole("button", { name: "已归档" }));
    expect(navigate).toHaveBeenCalledWith({ view: "projects", scope: "archived" });
    rerender(<ProjectsView navigate={navigate} scope="archived" />);
    await screen.findByText("Archived");
    const row = screen.getByText("Archived").closest("article")!;
    vi.mocked(api.listProjectCards).mockResolvedValue([{ ...active, visibility: "archived" }, { ...archived, visibility: "normal" }]);
    await act(async () => { fireEvent.click(within(row).getByRole("button", { name: "恢复项目" })); });
    expect(api.restoreProject).toHaveBeenCalledWith(archived.id);
    await vi.waitFor(() => expect(screen.queryByText("Archived")).toBeNull());
  });

  it("archive view restricts delete and bulk deletion to eligible projects", async () => {
    const projects = [
      card({ id: "normal", name: "Normal", visibility: "normal", session_count: 0 }),
      card({ id: "empty", name: "Empty", visibility: "archived", session_count: 0 }),
      card({ id: "occupied", name: "Occupied", visibility: "archived", session_count: 1 }),
      card({ id: "chat", name: "Chat", visibility: "archived", session_count: 0, purpose: "chat" }),
      card({ id: "agent", name: "Assistant", visibility: "archived", session_count: 0, is_agent: true }),
    ];
    vi.mocked(api.listProjectCards).mockResolvedValue(projects);
    vi.mocked(api.deleteProjectsPermanently).mockResolvedValue({ warnings: [] });
    render(<ProjectsView navigate={navigate} scope="archived" />);
    await screen.findByText("Empty");
    expect(screen.queryByText("Normal")).toBeNull();
    expect(screen.queryByRole("button", { name: "新增项目" })).toBeNull();
    const row = (name: string) => within(screen.getByText(name).closest("article")!);
    expect((row("Empty").getByRole("button", { name: "永久删除项目" }) as HTMLButtonElement).disabled).toBe(false);
    expect((row("Occupied").getByRole("button", { name: "永久删除项目" }) as HTMLButtonElement).disabled).toBe(true);
    expect(row("Chat").queryByRole("button", { name: "永久删除项目" })).toBeNull();
    expect(screen.queryByText("Assistant")).toBeNull();
    // Confirmation is required for single-item delete; delegates to root modal.
    fireEvent.click(row("Empty").getByRole("button", { name: "永久删除项目" }));
    expect(screen.getByText("确定永久删除 「Empty」？")).toBeTruthy();
    expect(api.deleteProjectsPermanently).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole("button", { name: "取消" }));
    expect(screen.queryByText("确定永久删除 「Empty」？")).toBeNull();

    // Confirmation is required; bulk deletion excludes occupied and built-in projects.
    fireEvent.click(screen.getByRole("button", { name: "删除全部" }));
    expect(api.deleteProjectsPermanently).not.toHaveBeenCalled();
    expect(screen.queryByText(/档案目录及其中的文件也会永久删除/)).toBeNull();
    await screen.findByText("无关联任务。");
    await act(async () => { fireEvent.click(screen.getByRole("button", { name: /^永久删除$/ })); });
    expect(vi.mocked(api.deleteProjectsPermanently).mock.calls).toEqual([[["empty"], {revision:"v1", delete_tasks:[], unlink_tasks:[]}, undefined]]);
  });

});

it("removes a deleted project immediately and keeps it out of a late refresh", async () => {
  const gone = card({ id: "gone", name: "删除项目" });
  const kept = card({ id: "kept", name: "保留项目" });
  let finishRefresh!: (cards: ProjectCardData[]) => void;
  const refresh = new Promise<ProjectCardData[]>(resolve => { finishRefresh = resolve; });
  vi.mocked(api.listProjectCards).mockResolvedValueOnce([gone, kept]).mockReturnValueOnce(refresh);
  render(<ProjectsView navigate={navigate} />);
  await screen.findByText("删除项目");

  act(() => invalidateTargets({ projectIds: ["gone"] }));
  expect(screen.queryByText("删除项目")).toBeNull();
  expect(screen.getByText("保留项目")).toBeTruthy();

  await act(async () => finishRefresh([gone, { ...kept, name: "更新后的项目" }]));
  expect(screen.getByText("更新后的项目")).toBeTruthy();
  expect(screen.queryByText("删除项目")).toBeNull();
});

it("intersects complete lookup matches with project filters and preserves sorting", async () => {
  vi.mocked(api.listProjectCards).mockResolvedValue([
    card({ id: "late", name: "Late result", missing_path_count: 1 }),
    card({ id: "healthy", name: "Healthy result" }),
    card({ id: "archived", name: "Archived result", visibility: "archived", missing_path_count: 1 }),
  ]);
  vi.mocked(api.matchObjects).mockResolvedValue([...Array.from({length:30},(_,n)=>`outside-${n}`),"late","healthy","archived"]);
  render(<ProjectsView navigate={navigate} />);
  await screen.findByText("Healthy result");
  fireEvent.click(screen.getByRole("button", { name: "筛选" }));
  fireEvent.click(screen.getByRole("menuitemcheckbox", { name: "有目录缺失" }));
  fireEvent.change(screen.getByRole("textbox", {name:"搜索项目"}), {target:{value:"result"}});
  await screen.findByText("Late result");
  expect(screen.queryByText("Healthy result")).toBeNull();
  expect(screen.queryByText("Archived result")).toBeNull();
  await waitFor(()=>expect(api.matchObjects).toHaveBeenCalledWith("project","result", ["late"]));
});

it("keeps projects separate in both board modes even when repository and project IDs match", async () => {
  const repository_key = "2".repeat(64);
  const localCard = { ...card(), repository_key };
  vi.mocked(api.listProjectCards).mockResolvedValue([localCard]);
  const origin = "https://desk.test.ts.net";
  const peer = createMobileApi(<T,>(path: string) => Promise.resolve((path === "/status"
    ? { authorized: true, device_id: "peer" }
    : path === "/projects" ? [{ id: "p-1", name: "别名", repository_key }, { id: "a", name: "远程档案" }]
    : path === "/agents" ? [{ id: "agent", project_id: "a", name: "远程智能体" }] : []) as T), origin);
  render(<LinkedProvider sources={[{ name: "desk", origin, api: peer, memory: createMemory() }]}>
    <ProjectsView navigate={navigate} />
  </LinkedProvider>);
  await screen.findByText("别名");
  for (const mode of ["卡片视图", "列表视图"]) {
    fireEvent.click(screen.getByRole("button", { name: mode }));
    expect(screen.queryByText("远程档案")).toBeNull();
    expect(screen.getByText("共 2 项")).toBeTruthy();
    expect(screen.queryByRole("region", { name: /同一仓库/ })).toBeNull();
    fireEvent.click(screen.getByText("别名"));
    expect(navigate).toHaveBeenLastCalledWith({ view: "linked", origin, target: { kind: "project", id: "p-1", title: "别名" } });
    fireEvent.click(screen.getByText("NoEnding"));
    expect(navigate).toHaveBeenLastCalledWith({ view: "project", projectId: "p-1", initialTitle: "NoEnding" });
  }
});

it("requires a fresh deletion preview after unfinished tasks or a changed snapshot", async () => {
  vi.mocked(api.listProjectCards).mockResolvedValue([
    card({ id:"empty", name:"Empty", visibility:"archived", session_count:0 }),
  ]);
  const old = {revision:"before",delete_tasks:[{id:"one",title:"旧验收"}],unlink_tasks:[{id:"two",title:"跨项目验收"}]};
  const latest = {...old,revision:"after",delete_tasks:[{id:"three",title:"新增验收"}]};
  vi.mocked(api.projectDeletionImpact)
    .mockRejectedValueOnce(new Error("仍有未完成任务「部署」"))
    .mockResolvedValueOnce(old).mockResolvedValueOnce(latest);
  vi.mocked(api.deleteProjectsPermanently).mockRejectedValueOnce(new Error("项目关联已变化"))
    .mockResolvedValueOnce({warnings:[]});
  render(<ProjectsView navigate={navigate} scope="archived" />);
  fireEvent.click(await screen.findByRole("button",{name:"永久删除项目"}));
  const confirm = screen.getByRole("button",{ name:"永久删除" });
  expect(confirm).toHaveProperty("disabled", true);
  expect((await screen.findByRole("alert")).textContent).toContain("未完成任务「部署」");
  expect(confirm).toHaveProperty("disabled",true);
  expect(api.deleteProjectsPermanently).not.toHaveBeenCalled();
  fireEvent.click(screen.getByRole("button",{name:"重试读取"}));
  await screen.findByText("旧验收");
  screen.getByText(/失去最后一个本地项目/);
  screen.getByText("同时永久删除任务（1）");
  screen.getByText("仅解除关联，保留任务（1）");
  screen.getByText("跨项目验收");
  fireEvent.click(confirm);
  expect((await screen.findByRole("alert")).textContent).toContain("项目关联已变化");
  expect(confirm).toHaveProperty("disabled",true);
  expect(api.deleteProjectsPermanently).toHaveBeenCalledTimes(1);
  expect(api.projectDeletionImpact).toHaveBeenCalledTimes(2);
  fireEvent.click(screen.getByRole("button",{name:"重试读取"}));
  await screen.findByText("新增验收");
  expect(screen.queryByText("旧验收")).toBeNull();
  expect(api.deleteProjectsPermanently).toHaveBeenCalledTimes(1);
  fireEvent.click(confirm);
  await waitFor(()=>expect(screen.queryByRole("dialog")).toBeNull());
  expect(vi.mocked(api.deleteProjectsPermanently).mock.calls).toEqual([
    [["empty"],old,undefined], [["empty"],latest,undefined],
  ]);
});
