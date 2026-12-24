import { session as makeSession } from "./sessionFixtures";
import { createMemory } from "../../mobile/MobileApp";
import { createMobileApi } from "../../mobile/api";
import { LinkedProvider } from "../workspaces/linked";
import CommandPalette from "../../components/CommandPalette";
import { clearReadResources } from "../../hooks/readResource";
import { invalidateTargets, removedTargets } from "../../app/removedTargets";

import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import SessionsView, { clearSessionsCache } from "./SessionsView";
import { api } from "../../api";
import { listen } from "@tauri-apps/api/event";
import { viewState } from "../../hooks/useViewState";
import type { Session } from "../../types";

vi.mock("../../api", () => ({
  api: { matchObjects: vi.fn().mockResolvedValue([]),
    getSessionTerminalStates: vi.fn(async (ids: string[]) => Object.fromEntries(ids.map(id => [id, { available: true, reason: null }]))),
    listSessions: vi.fn(),
    listProjects: vi.fn(), lookupNavigation: vi.fn(),
    listIngestSources: vi.fn(),
    archiveSession: vi.fn(),
    restoreSession: vi.fn(),
    getSessionLocalDeletePreview: vi.fn(),
    permanentlyDeleteSession: vi.fn(),
    getToolStatus: vi.fn().mockResolvedValue({}),
    continueSessionDesktop: vi.fn().mockResolvedValue({ uri: "x://y", note: "已打开" }),
    terminalList: vi.fn().mockResolvedValue([]),
  },
}));

// 组件挂载时订阅刷新事件；测试环境没有 Tauri IPC。
vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn(() => Promise.resolve(() => {})),
}));

const navigate = vi.fn();

function session(over: Partial<Session> = {}): Session {
  return makeSession("s1", {
    root_native_session_id: "a1",
    title: "会话",
    cwd: "/repo",
    started_at: "2026-09-01T00:00:00Z",
    last_activity_at: "2026-09-02T00:00:00Z",
    last_conversation_at: "2026-09-02T00:00:00Z",
    ...over,
  });
}

beforeEach(() => {
  Object.values(removedTargets).forEach(ids => ids.clear());
  navigate.mockClear();
  vi.mocked(api.matchObjects).mockReset().mockResolvedValue([]);
  clearReadResources();
  clearSessionsCache();
  viewState.clear(); localStorage.clear();
  vi.mocked(api.listSessions).mockReset();
  vi.mocked(api.listProjects).mockReset().mockResolvedValue([]);
  vi.mocked(api.listIngestSources).mockReset().mockResolvedValue([{ id: "src", agent: "codex", path: "/p", origin: "default", created_at: "", exists: true }] as never);
  vi.mocked(listen).mockReset().mockResolvedValue(() => {});
});

afterEach(cleanup);

it("offers source configuration when a directory is missing and can start an independent session", async () => {
  vi.mocked(api.listSessions).mockResolvedValue([]);
  vi.mocked(api.listIngestSources).mockResolvedValue([
    { id: "missing", agent: "codex", path: "/missing/history", origin: "default", exists: false },
  ]);
  render(<SessionsView navigate={navigate} />);
  await screen.findByText("来源目录不存在：/missing/history");
  fireEvent.click(screen.getByRole("button", { name: "配置会话来源" }));
  expect(navigate).toHaveBeenLastCalledWith({ view: "agent-tools" });
  navigate.mockClear();
  const buttons = screen.getAllByRole("button", { name: "新建会话" });
  expect(buttons).toHaveLength(2);
  buttons.forEach((button) => fireEvent.click(button));
  expect(navigate).toHaveBeenCalledTimes(2);
  expect(navigate).toHaveBeenCalledWith({ view: "new-session" });
  expect(screen.queryByRole("dialog")).toBeNull();
});

it("loads archived sessions and keeps search and archive actions available", async () => {
  vi.mocked(api.listSessions).mockResolvedValue([session({ title: "归档会话", archived_at: "2026-10-08" })]);
  render(<SessionsView navigate={navigate} scope="archived" />);
  await screen.findByText("归档会话");
  expect(api.listSessions).toHaveBeenCalledWith(undefined, undefined, "archived");
  screen.getByRole("button", { name: "取消归档归档会话" });
  screen.getByRole("button", { name: "永久删除归档会话" });
  expect(screen.queryByRole("button", { name: "新建会话" })).toBeNull();
  fireEvent.change(screen.getByRole("textbox", { name: "搜索会话" }), { target: { value: "不匹配" } });
  await screen.findByText("没有符合当前筛选条件的会话");
  expect(screen.queryByText("归档会话")).toBeNull();
});

it("bulk-deletes the archived sessions after confirmation", async () => {
  vi.mocked(api.listSessions).mockResolvedValue([
    session({ id: "archived-one", title: "归档会话一", archived_at: "2026-10-11" }),
    session({ id: "archived-two", title: "归档会话二", archived_at: "2026-10-11" }),
  ]);
  vi.mocked(api.permanentlyDeleteSession).mockReset().mockResolvedValue({ purged: true } as never);
  await act(async () => { render(<SessionsView navigate={navigate} scope="archived" />); });
  await screen.findByText("归档会话一");
  fireEvent.click(screen.getByRole("button", { name: "删除全部" }));
  expect(api.permanentlyDeleteSession).not.toHaveBeenCalled();
  const buttons = screen.getAllByRole("button", { name: "删除全部" });
  await act(async () => { fireEvent.click(buttons[buttons.length - 1]); });
  expect(vi.mocked(api.permanentlyDeleteSession).mock.calls.map(([id]) => id).sort()).toEqual([
    "archived-one", "archived-two",
  ]);
});

it("immediately removes a deleted session and ignores a stale board refresh", async () => {
  vi.mocked(api.listSessions).mockResolvedValue([session({ id: "gone", title: "删除会话" }), session({ id: "kept", title: "保留会话" })]);
  render(<SessionsView navigate={navigate} />);
  await screen.findByText("删除会话");
  act(() => invalidateTargets({ sessionIds: ["gone"] }));
  expect(screen.queryByText("删除会话")).toBeNull();
  await act(async () => {});
  expect(screen.queryByText("删除会话")).toBeNull();
  expect(screen.getByText("保留会话")).toBeTruthy();
});

it("matches all session identities before the visible card limit", async () => {
  const sessions = Array.from({length:125}, (_,n)=>session({id:`s-${n}`, title:`Session ${n}`}));
  vi.mocked(api.listSessions).mockResolvedValue(sessions);
  vi.mocked(api.matchObjects).mockResolvedValue(["s-124"]);
  render(<SessionsView navigate={navigate} />);
  await screen.findByText("Session 0");
  expect(screen.queryByText("Session 124")).toBeNull();
  fireEvent.change(screen.getByRole("textbox",{name:"搜索会话"}),{target:{value:"native-id"}});
  await screen.findByText("Session 124");
  expect(screen.queryByText("Session 0")).toBeNull();
  expect(api.matchObjects).toHaveBeenCalledWith("session","native-id", sessions.map(session => session.id));
});

it("isolates project filters and search results across devices sharing a repository", async () => {
  const origin = "https://dev.test.ts.net";
  const project = { id: "p1", name: "本机工程", git_id: "git", name_customized: true, visibility: "normal" as const,
    created_at: "", updated_at: "", repository_key: "f".repeat(64) };
  vi.mocked(api.listProjects).mockResolvedValue([project]);
  vi.mocked(api.listSessions).mockResolvedValue([session({ title: "本机代码", project_id: "p1", workspace_path_id: "w" })]);
  vi.mocked(api.lookupNavigation).mockResolvedValue({ items: [], has_more: false });
  const peer = createMobileApi(<T,>(path: string) => Promise.resolve((path === "/status" ? { authorized: true, device_id: "grant" }
    : path === "/projects" ? [{ id: "p2", name: "远端别名", repository_key: project.repository_key }, { id: "p1", name: "其他" }]
    : path.startsWith("/sessions?") ? [{ id: "s1", title: "远程代码", project_id: "p2", live: false, agent: "codex" },
      ...Array.from({ length: 50 }, (_, i) => ({ id: "s-" + i, title: "任务" + i, project_id: "p2", live: false, agent: "codex" })),
      { id: "other", title: "不相关", project_id: "p1", live: false, agent: "codex" }] : []) as T), origin);
  const sources = [{ name: "dev", origin, api: peer, memory: createMemory() }];
  const board = render(<LinkedProvider sources={sources}><SessionsView navigate={navigate} /></LinkedProvider>);
  await screen.findByText("不相关");
  fireEvent.click(screen.getByRole("button", { name: "筛选" }));
  fireEvent.click(await screen.findByRole("menuitemcheckbox", { name: "本机工程" }));
  expect(screen.queryByText("不相关")).toBeNull();
  expect(screen.getByText("本机代码")).toBeTruthy();
  expect(screen.queryByText("远程代码")).toBeNull();
  fireEvent.click(screen.getByRole("menuitemcheckbox", { name: "本机工程" }));
  fireEvent.click(await screen.findByRole("menuitemcheckbox", { name: /来自 dev.*远端别名/ }));
  expect(screen.queryByText("本机代码")).toBeNull();
  expect(screen.getByText("远程代码")).toBeTruthy();
  fireEvent.keyDown(document, { key: "Escape" });
  fireEvent.click(screen.getByRole("button", { name: "工作区：全部工作区" }));
  fireEvent.click(screen.getByRole("menuitemcheckbox", { name: "本机" }));
  expect(screen.getByText("本机代码")).toBeTruthy();
  expect(screen.queryByText("远程代码")).toBeNull();
  expect(screen.queryByRole("button", { name: /移除项目筛选/ })).toBeNull();
  fireEvent.click(screen.getByRole("menuitemcheckbox", { name: /来自 dev/ }));
  expect(screen.getByText("远程代码")).toBeTruthy();
  fireEvent.keyDown(document, { key: "Escape" });
  fireEvent.click(screen.getByRole("button", { name: "移除工作区筛选 本机" }));
  expect(screen.queryByText("本机代码")).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "清除筛选" }));
  expect(screen.getByText("本机代码")).toBeTruthy();
  board.rerender(<LinkedProvider sources={sources}><CommandPalette navigate={navigate} onClose={vi.fn()} /></LinkedProvider>);
  fireEvent.change(screen.getByRole("combobox"), { target: { value: "远端别名" } });
  await screen.findByRole("option", { name: /远端别名.*项目/ });
  expect(screen.queryByRole("option", { name: /本机工程/ })).toBeNull();
  expect(screen.getByText(/结果较多/)).toBeTruthy();
  fireEvent.click(await screen.findByRole("option", { name: /远程代码/ }));
  expect(navigate).toHaveBeenLastCalledWith({ view: "linked", origin, target: { kind: "session", id: "s1", title: "远程代码" } });
});
