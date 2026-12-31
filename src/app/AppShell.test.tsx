import { clearReadResources } from "../hooks/readResource";
import { preloadAgentToolsCache } from "../features/agent-tools/agentToolsCache";
import { invalidateTargets, removedTargets } from "./removedTargets";
import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import AppShell from "./AppShell";
import { showToast } from "../components/Toast";
import { sessionPages, sessionTerminals } from "../features/sessions/sessionNavigation";
import type { Route } from "./routes";
import { api } from "../api";
import { sessionDetailCache } from "../features/sessions/sessionDetailCache";
import { useContext, useState } from "react";
import { ConversationPair } from "./conversationPanes";
import { listen } from "@tauri-apps/api/event";
import { useRefreshSignal } from "../components/common";
import { projectDetailCache } from "../features/projects/projectDetailCache";
import { taskOverview } from "../features/workstreams/taskSpace";
import { skillDetailCache, clearSkillDetailCache } from "../features/skills/skillDetailCache";
import { clearProjectCardsCache } from "../features/projects/projectCardsCache";
import { clearWorkstreamCardsCache } from "../features/workstreams/useWorkstreamCards";
import { clearSessionsCache } from "../features/sessions/sessionsCache";
import { setPackageCatalogCache } from "../features/packages/packageDetailCache";
const modulePreparation = vi.hoisted(() => vi.fn());

const focusListener = vi.hoisted(() => ({
  callback: undefined as undefined | ((event: { payload: boolean }) => void),
}));
const appForeground = vi.hoisted(() => vi.fn().mockResolvedValue({ queued: true }));

vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn().mockResolvedValue(() => {}) }));
vi.mock("@tauri-apps/api/window", () => ({
  getCurrentWindow: () => ({
    onFocusChanged: (callback: (event: { payload: boolean }) => void) => {
      focusListener.callback = callback;
      return Promise.resolve(() => {});
    },
  }),
}));
vi.mock("../api", () => ({ api: {
  desktopLaunchStatus: vi.fn().mockResolvedValue(null), appForeground, takeBackgroundSettingsRequest: vi.fn().mockResolvedValue(false), getSessionDetail: vi.fn(), taskRead: vi.fn(),
  listOverviewTasks: vi.fn().mockResolvedValue([]), recentIdeas: vi.fn().mockResolvedValue({ items: [], next_cursor: null }),
  listProjectCards: vi.fn(), listWorkstreamCards: vi.fn(), getDefaultTool: vi.fn(), listSessions: vi.fn(), listProjects: vi.fn(),
  listSkillCatalog: vi.fn(), listPackages: vi.fn(),   mailboxList: vi.fn(), getOperationStatus: vi.fn(),
  getWorkspaceSettings: vi.fn(), getProjectDetail: vi.fn(),
} }));
// 导航用例默认 运行工具 数据已预热，首次读取的等待由下面的独立用例覆盖。
vi.mock("../features/agent-tools/agentToolsCache", async importOriginal => ({
  ...await importOriginal<typeof import("../features/agent-tools/agentToolsCache")>(), preloadAgentToolsCache: vi.fn(),
}));
vi.mock("../layout/Sidebar", () => ({ default: function Sidebar({ collapsed, hidden }: { collapsed?: boolean; hidden?: boolean }) {
  const pair = useContext(ConversationPair);
  return <aside id="session-sidebar" aria-label="会话侧边栏" hidden={collapsed || hidden}>
    {pair && <button onClick={() => pair.beside({ view: "session", sessionId: "b", initialTitle: "会话乙", entry: "conversation" })}>并排打开乙</button>}
  </aside>;
} }));
const pageNavigation = vi.hoisted(() => ({ navigate: undefined as undefined | ((route: Route) => void) }));
const sessionNavigation = vi.hoisted(() => ({ navigate: undefined as undefined | ((route: Route) => void) }));
vi.mock("./Router", () => ({ prepareRouteModule: modulePreparation, default: ({ route, navigate }: { route: Route; navigate: (route: Route) => void }) => {
  const [draft, setDraft] = useState("");
  pageNavigation.navigate = navigate;
  if (["new-session", "sessions", "session", "terminal"].includes(route.view)) sessionNavigation.navigate = navigate;
  return <>
    <output aria-label="当前页面">{route.view}</output>
    <output aria-label="页面参数">{JSON.stringify(route)}</output>
    {route.view === "new-session" && <input aria-label="会话草稿" value={draft} onChange={e => setDraft(e.target.value)} />}
  </>;
} }));
vi.mock("../components/Toast", () => ({ default: () => null, showToast: vi.fn() }));
vi.mock("../components/CommandPalette", () => ({ default: ({ navigate, onClose }: { navigate: (route: Route) => void; onClose: () => void }) => <div role="dialog" aria-label="查找">
  <button onClick={() => { navigate({ view: "agent-tools", agent: "codex" }); onClose(); }}>进入 运行工具详情</button>
</div> }));
vi.mock("../features/launcher/LaunchResultModal", () => ({ LaunchDetailsHost: () => null }));

beforeEach(() => {
  vi.mocked(preloadAgentToolsCache).mockReset();
  clearReadResources(); clearProjectCardsCache(); clearWorkstreamCardsCache(); clearSessionsCache(); clearSkillDetailCache(); setPackageCatalogCache(null);
  vi.mocked(api.listProjectCards).mockReset().mockResolvedValue([]);
  vi.mocked(api.listWorkstreamCards).mockReset().mockResolvedValue([]);
  vi.mocked(api.listSessions).mockReset().mockResolvedValue([]);
  vi.mocked(api.listProjects).mockReset().mockResolvedValue([]);
  vi.mocked(api.listSkillCatalog).mockReset().mockResolvedValue({ resources: [], locations: [], warnings: [] });
  vi.mocked(api.listPackages).mockReset().mockResolvedValue({ packages: [], warnings: [] });
  vi.mocked(api.getDefaultTool).mockReset().mockResolvedValue(null);
  vi.mocked(api.mailboxList).mockReset().mockResolvedValue({ items: [], unread: 0, total: 0, next_cursor: null });
  vi.mocked(api.getOperationStatus).mockReset().mockResolvedValue([]);
  vi.mocked(api.getWorkspaceSettings).mockReset().mockResolvedValue({} as never);
  Object.values(removedTargets).forEach(ids => ids.clear());
  vi.mocked(listen).mockClear();
  sessionDetailCache.clear();
  projectDetailCache.clear(); taskOverview.clear(); skillDetailCache.clear();
  modulePreparation.mockReset();
  vi.mocked(api.getSessionDetail).mockReset();
  sessionPages.clear(); sessionTerminals.clear();
  localStorage.clear();
  appForeground.mockClear();
  sessionNavigation.navigate = undefined;
});
afterEach(cleanup);

async function openNewSession() {
  localStorage.setItem("noending.sidebarCollapsed", "true");
  render(<AppShell />);
  await act(async () => { fireEvent.click(screen.getByRole("button", { name: "新建会话" })); });
}

it("starts on one overview without mounting a hidden session, then preserves drafts across home visits", async () => {
  localStorage.setItem("noending.sidebarCollapsed", "true");
  render(<AppShell />);
  expect(screen.getAllByLabelText("当前页面").map(el => el.textContent)).toEqual(["overview"]);
  expect(screen.getByRole("button", { name: "工作概览" }).getAttribute("aria-current")).toBe("page");
  expect(screen.getByRole("button", { name: "返回上一页" })).toHaveProperty("disabled", true);
  expect(sessionNavigation.navigate).toBeUndefined();
  await act(async () => { fireEvent.click(screen.getByRole("button", { name: "新建会话" })); });
  fireEvent.change(screen.getByLabelText("会话草稿"), { target: { value: "稍后继续" } });
  await act(async () => { fireEvent.click(screen.getByRole("button", { name: "工作概览" })); });
  expect(screen.getByRole("status", { name: "当前页面" }).textContent).toBe("overview");
  await act(async () => { fireEvent.click(screen.getByRole("button", { name: "会话" })); });
  expect(screen.getByLabelText("会话草稿")).toHaveProperty("value", "稍后继续");
});

it.each([480, 1050])("keeps the overview separate from both conversation panes at %i px", async width => {
  const size = vi.spyOn(HTMLElement.prototype, "clientWidth", "get").mockReturnValue(width);
  try {
    for (const id of ["a", "b"]) sessionDetailCache.set(id, { session: { id, agent: "codex" } } as never);
    render(<AppShell />);
    const visible = () => screen.getAllByRole("status", { name: "页面参数" }).map(el => {
      const route = JSON.parse(el.textContent!);
      return route.sessionId ?? route.view;
    });
    expect(visible()).toEqual(["overview"]);
    await act(async () => { pageNavigation.navigate!({ view: "session", sessionId: "a", initialTitle: "会话甲", entry: "conversation" }); });
    expect(visible()).toEqual(["a"]);
    await act(async () => { fireEvent.click(screen.getByRole("button", { name: "并排打开乙" })); });
    expect(visible()).toEqual(width === 480 ? ["b"] : ["a", "b"]);
    await act(async () => { fireEvent.click(screen.getByRole("button", { name: "工作概览" })); });
    expect(visible()).toEqual(["overview"]);
    expect(screen.queryByRole("button", { name: "并排打开乙" })).toBeNull();
    await act(async () => { fireEvent.click(screen.getByRole("button", { name: "返回上一页" })); });
    expect(visible()).toEqual(width === 480 ? ["a"] : ["a", "b"]);
  } finally { size.mockRestore(); }
});

it("keeps the current page until AgentTool header prerequisites are ready", async () => {
  let finish!: () => void;
  vi.mocked(preloadAgentToolsCache).mockReturnValue(new Promise(resolve => { finish = resolve; }));
  render(<AppShell />);
  await act(async () => { fireEvent.click(screen.getByRole("button", { name: "运行工具" })); });
  expect(screen.getByRole("status", { name: "当前页面" }).textContent).toBe("overview");
  await act(async () => { finish(); });
  expect(screen.getByRole("status", { name: "当前页面" }).textContent).toBe("agent-tools");
});

it("prepares task detail before navigation and leaves candidate reads to the dialog", async () => {
  let finish!: (room: Awaited<ReturnType<typeof api.taskRead>>) => void;
  vi.mocked(api.taskRead).mockImplementation(() => new Promise(resolve => { finish = resolve; }));
  render(<AppShell />);
  await act(async () => { pageNavigation.navigate!({ view: "workstream", workstreamId: "task" }); });
  await waitFor(() => expect(finish).toBeTypeOf("function"));
  expect(screen.getByRole("status", { name: "当前页面" }).textContent).toBe("overview");
  await act(async () => { finish({ task_id: "task", title: "协作任务", items: [], dispatches: [] }); });
  expect(screen.getByRole("status", { name: "当前页面" }).textContent).toBe("workstream");
});

it("refreshes visible data when a CLI business operation completes", async () => {
  function RefreshConsumer() {
    const [count, setCount] = useState(0);
    useRefreshSignal(() => setCount(value => value + 1));
    return <output aria-label="数据刷新次数">{count}</output>;
  }
  render(<><AppShell /><RefreshConsumer /></>);
  const listener = vi.mocked(listen).mock.calls.find(([name]) => name === "cli-data-changed")?.[1];
  expect(listener).toBeDefined();
  await act(async () => { listener!({ event: "cli-data-changed", id: 1, payload: null }); });
  expect(screen.getByRole("status", { name: "数据刷新次数" }).textContent).toBe("1");
});

it("reports template and mail delivery failures without asking users to save again", async () => {
  render(<AppShell />);
  const event = "mailbox-notification-error";
  const listener = vi.mocked(listen).mock.calls.find(([name]) => name === event)?.[1];
  const payload = { session_id: "s", error: "请在原会话查信" };
  await act(async () => { listener!({ event, id: 1, payload }); });
  expect(showToast).toHaveBeenCalledWith("来信已保存，提醒可能未送达。请在原会话查信");
  const sync = vi.mocked(listen).mock.calls.find(([name]) => name === "template-sync-error")?.[1];
  await act(async () => { sync!({ event: "template-sync-error", id: 2, payload: "Pi 同名入口" }); });
  expect(showToast).toHaveBeenCalledWith("模板已更新，部分运行工具的快捷入口未同步。Pi 同名入口");
});

it("keeps icon navigation fixed and allows toggling the session sidebar in any section", async () => {
  render(<AppShell />);
  const rail = screen.getByRole("navigation", { name: "工作区导航" });
  expect(screen.getByRole("complementary", { name: "会话侧边栏" })).toBeTruthy();
  expect(screen.getByRole("separator")).toBeTruthy();
  const toggle = screen.getByRole("button", { name: "收起侧边栏" });
  const search = screen.getByRole("button", { name: "查找" });
  expect(search.textContent).toBe("");
  expect(search.nextElementSibling).toBe(toggle);
  expect(toggle.getAttribute("aria-expanded")).toBe("true");
  expect(document.getElementById(toggle.getAttribute("aria-controls")!)).toBe(screen.getByRole("complementary", { name: "会话侧边栏" }));

  await act(async () => { fireEvent.click(screen.getByRole("button", { name: "项目" })); });
  expect(screen.getByRole("status", { name: "当前页面" }).textContent).toBe("projects");
  expect(screen.getByRole("navigation", { name: "工作区导航" })).toBe(rail);

  // In projects section, session sidebar is still available and can be collapsed
  expect(screen.getByRole("complementary", { name: "会话侧边栏" })).toBeTruthy();
  expect(screen.getByRole("separator")).toBeTruthy();
  await act(async () => { fireEvent.click(screen.getByRole("button", { name: "收起侧边栏" })); });
  expect(screen.queryByRole("complementary", { name: "会话侧边栏" })).toBeNull();
  expect(screen.queryByRole("separator")).toBeNull();
  expect(search.nextElementSibling).toBe(screen.getByRole("button", { name: "展开侧边栏" }));
  expect(toggle.getAttribute("aria-expanded")).toBe("false");

  // Re-expand in projects section
  await act(async () => { fireEvent.click(screen.getByRole("button", { name: "展开侧边栏" })); });
  expect(toggle.getAttribute("aria-expanded")).toBe("true");
  expect(screen.getByRole("complementary", { name: "会话侧边栏" })).toBeTruthy();
  expect(screen.getByRole("separator")).toBeTruthy();

  // The first visit opens the sessions board when there is no session to restore.
  await act(async () => { fireEvent.click(screen.getByRole("button", { name: "会话" })); });
  expect(screen.getByRole("status", { name: "当前页面" }).textContent).toBe("sessions");
  expect(screen.getByRole("complementary", { name: "会话侧边栏" })).toBeTruthy();
});

it("preserves the session page's unsent state while opening AgentTool details from lookup", async () => {
  await openNewSession();
  fireEvent.change(screen.getByRole("textbox", { name: "会话草稿" }), { target: { value: "未发送的消息" } });
  await act(async () => { fireEvent.click(screen.getByRole("button", { name: "任务" })); });
  await act(async () => { fireEvent.click(screen.getByRole("button", { name: "查找" })); });
  expect(screen.getByRole("dialog", { name: "查找" })).toBeTruthy();
  await act(async () => { fireEvent.click(screen.getByRole("button", { name: "进入 运行工具详情" })); });
  expect(screen.getByRole("status", { name: "当前页面" }).textContent).toBe("agent-tools");
  await act(async () => { fireEvent.click(screen.getByRole("button", { name: "返回上一页" })); });
  await act(async () => { fireEvent.click(screen.getByRole("button", { name: "返回上一页" })); });
  expect(screen.getByRole("status", { name: "当前页面" }).textContent).toBe("new-session");
  expect((screen.getByRole("textbox", { name: "会话草稿" }) as HTMLInputElement).value).toBe("未发送的消息");
});

it("restores the last session page and parameters across history navigation", async () => {
  const route: Route = { view: "session", sessionId: "s-4", entry: "conversation", initialTitle: "Existing", initialTool: "codex" };
  sessionDetailCache.set("s-4", { session: { id: "s-4", title: "Existing", agent: "codex" } } as never);
  render(<AppShell />);
  await act(async () => { pageNavigation.navigate!(route); });
  await act(async () => { fireEvent.click(screen.getByRole("button", { name: "项目" })); });
  await act(async () => { fireEvent.click(screen.getByRole("button", { name: "返回上一页" })); });
  expect(JSON.parse(screen.getByRole("status", { name: "页面参数" }).textContent!)).toEqual(route);
  await act(async () => { fireEvent.click(screen.getByRole("button", { name: "前进到下一页" })); });
  expect(screen.getByRole("status", { name: "当前页面" }).textContent).toBe("projects");
  await act(async () => { fireEvent.click(screen.getByRole("button", { name: "返回上一页" })); });
  expect(JSON.parse(screen.getByRole("status", { name: "页面参数" }).textContent!)).toEqual(route);
});

it("treats the agent and project entrances as one history entry", async () => {
  const project: Route = { view: "project", projectId: "agent-detail", initialTitle: "评审员" };
  projectDetailCache.set(project.projectId, { project: { name: "评审员" }, agent: { id: "a" } } as never);
  render(<AppShell />);
  const currentRoute = () => JSON.parse(screen.getByRole("status", { name: "页面参数" }).textContent!);
  const start = currentRoute();
  await act(async () => { pageNavigation.navigate!(project); });
  expect(currentRoute()).toEqual({ ...project, fromAgents: true });
  await act(async () => { pageNavigation.navigate!({ ...project, fromAgents: true }); });
  await act(async () => { fireEvent.click(screen.getByRole("button", { name: "返回上一页" })); });
  expect(currentRoute()).toEqual(start);
});

it("remembers a background launch result without changing the current section", async () => {
  await openNewSession();
  const finishLaunch = sessionNavigation.navigate!;
  await act(async () => { fireEvent.click(screen.getByRole("button", { name: "运行工具" })); });
  act(() => finishLaunch({ view: "terminal", terminalId: "t-created" }));
  expect(screen.getByRole("status", { name: "当前页面" }).textContent).toBe("agent-tools");
  await act(async () => { fireEvent.click(screen.getByRole("button", { name: "会话" })); });
  expect(screen.getByRole("status", { name: "当前页面" }).textContent).toBe("new-session");
  await act(async () => { fireEvent.click(screen.getByRole("button", { name: "会话" })); });
  expect(screen.getByRole("status", { name: "当前页面" }).textContent).toBe("sessions");
});

it("remembers keyboard resizing, clamps width and resets on double click", async () => {
  const view = render(<AppShell />);
  const divider = screen.getByRole("separator");
  fireEvent.keyDown(divider, { key: "ArrowRight" });
  view.unmount();
  render(<AppShell />);
  const restored = screen.getByRole("separator");
  expect(restored.getAttribute("aria-valuenow")).toBe("256");
  fireEvent.keyDown(restored, { key: "End" });
  fireEvent.keyDown(restored, { key: "ArrowRight" });
  expect(restored.getAttribute("aria-valuenow")).toBe("360");
  fireEvent.keyDown(restored, { key: "Home" });
  fireEvent.keyDown(restored, { key: "ArrowLeft" });
  expect(restored.getAttribute("aria-valuenow")).toBe("200");
  fireEvent.doubleClick(restored);
  expect(restored.getAttribute("aria-valuenow")).toBe("248");
});

it("queues ingestion only after the window returns from the background", async () => {
  render(<AppShell />);
  const changed = focusListener.callback!;
  changed({ payload: true });
  expect(appForeground).not.toHaveBeenCalled();
  changed({ payload: false });
  changed({ payload: true });
  changed({ payload: true });

  await waitFor(() => expect(appForeground).toHaveBeenCalledTimes(1));
});

it("resolves an ID-only destination before changing pages, and cancels a late result after newer navigation", async () => {
  let resolve!: (value: Awaited<ReturnType<typeof api.getSessionDetail>>) => void;
  vi.mocked(api.getSessionDetail).mockImplementation(() => new Promise(done => { resolve = done; }));
  render(<AppShell />);
  await act(async () => { pageNavigation.navigate!({ view: "session", sessionId: "pending" }); });
  expect(screen.getByRole("status", { name: "当前页面" }).textContent).toBe("overview");
  await act(async () => resolve({ session: { id: "pending", title: "Ready", agent: "codex" } } as never));
  expect(JSON.parse(screen.getByRole("status", { name: "页面参数" }).textContent!)).toMatchObject({ view: "session", initialTitle: "Ready", initialTool: "codex" });
  await act(async () => { pageNavigation.navigate!({ view: "session", sessionId: "late" }); });
  await act(async () => { fireEvent.click(screen.getByRole("button", { name: "项目" })); });
  await act(async () => resolve({ session: { id: "late", title: "Late", agent: "codex" } } as never));
  expect(screen.getByRole("status", { name: "当前页面" }).textContent).toBe("projects");
});

it("waits for full header data even when a destination already supplies its title", async () => {
  let resolve!: (value: Awaited<ReturnType<typeof api.getSessionDetail>>) => void;
  vi.mocked(api.getSessionDetail).mockReturnValue(new Promise(done => { resolve = done; }));
  render(<AppShell />);
  await act(async () => { pageNavigation.navigate!({ view: "session", sessionId: "ready", initialTitle: "已知标题", initialTool: "codex" }); });
  expect(screen.getByRole("status", { name: "当前页面" }).textContent).toBe("overview");
  await act(async () => resolve({ session: { id: "ready", title: "已知标题", agent: "codex" } } as never));
  expect(screen.getByRole("status", { name: "当前页面" }).textContent).toBe("session");
});

it("retains the current page until code is ready and ignores a late destination after a newer choice", async () => {
  let finish!: () => void;
  modulePreparation.mockImplementation(route => route.view === "projects" ? new Promise<void>(done => { finish = done; }) : undefined);
  render(<AppShell />);
  await act(async () => { fireEvent.click(screen.getByRole("button", { name: "项目" })); });
  expect(screen.getByRole("status", { name: "当前页面" }).textContent).toBe("overview");
  await act(async () => { fireEvent.click(screen.getByRole("button", { name: "运行工具" })); });
  await act(async () => finish());
  expect(screen.getByRole("status", { name: "当前页面" }).textContent).toBe("agent-tools");
});

it("prepares back and forward destinations before hiding the current page", async () => {
  render(<AppShell />);
  await act(async () => { fireEvent.click(screen.getByRole("button", { name: "项目" })); });
  let finish!: () => void;
  modulePreparation.mockImplementation(() => new Promise<void>(done => { finish = done; }));
  await act(async () => { fireEvent.click(screen.getByRole("button", { name: "返回上一页" })); });
  expect(screen.getByRole("status", { name: "当前页面" }).textContent).toBe("projects");
  await act(async () => finish());
  expect(screen.getByRole("status", { name: "当前页面" }).textContent).toBe("overview");
  await act(async () => { fireEvent.click(screen.getByRole("button", { name: "前进到下一页" })); });
  expect(screen.getByRole("status", { name: "当前页面" }).textContent).toBe("overview");
  await act(async () => finish());
  expect(screen.getByRole("status", { name: "当前页面" }).textContent).toBe("projects");
});

it("keeps agent project launches and terminals in the session section", async () => {
  render(<AppShell />);
  await act(async () => { pageNavigation.navigate!({ view: "new-session", projectId: "agent-project" }); });
  expect(JSON.parse(screen.getByRole("status", { name: "页面参数" }).textContent!)).toEqual({ view: "new-session", projectId: "agent-project" });
  await act(async () => { sessionNavigation.navigate!({ view: "terminal", terminalId: "agent-terminal" }); });
  expect(screen.getByRole("button", { name: "会话" }).getAttribute("aria-current")).toBe("page");
  await act(async () => { fireEvent.click(screen.getByRole("button", { name: "项目" })); });
  await act(async () => { fireEvent.click(screen.getByRole("button", { name: "会话" })); });
  expect(JSON.parse(screen.getByRole("status", { name: "页面参数" }).textContent!)).toEqual({ view: "terminal", terminalId: "agent-terminal" });
});

it.each([
  { route: { view: "session", sessionId: "deleted", initialTitle: "S", initialTool: "codex" }, targets: { sessionIds: ["deleted"] }, replacement: { view: "sessions", scope: "archived" }, section: "会话" },
  { route: { view: "workstream", workstreamId: "deleted", initialTitle: "T" }, targets: { workstreamIds: ["deleted"] }, replacement: { view: "workstreams", scope: "archived" }, section: "任务" },
  { route: { view: "project", projectId: "deleted", initialTitle: "P" }, targets: { projectIds: ["deleted"] }, replacement: { view: "projects", scope: "archived" }, section: "项目" },
  { route: { view: "skill", resourceId: "skill1", projectId: "deleted", workspacePathId: "w1" }, targets: { projectIds: ["deleted"] }, replacement: { view: "skills" }, section: "技能" },
  { route: { view: "terminal", terminalId: "deleted", initialSessionId: "s" }, targets: { terminalIds: ["deleted"] }, replacement: { view: "session", sessionId: "s", initialTitle: "S", initialTool: "codex" }, section: "会话" },
] as const)("removes invalid $route.view routes from back/forward and section memory", async ({ route, targets, replacement, section }) => {
  if (route.view === "session") sessionDetailCache.set(route.sessionId, { session: { id: route.sessionId, title: route.initialTitle, agent: route.initialTool } } as never);
  if (route.view === "workstream") taskOverview.set(route.workstreamId, { title: route.initialTitle } as never);
  if (route.view === "project") projectDetailCache.set(route.projectId, { project: { name: route.initialTitle } } as never);
  if (route.view === "skill") skillDetailCache.set(route.resourceId, {} as never);
  if (replacement.view === "session") sessionDetailCache.set(replacement.sessionId, { session: { id: replacement.sessionId, title: replacement.initialTitle, agent: replacement.initialTool } } as never);
  render(<AppShell />);
  await act(async () => { pageNavigation.navigate!(route); });
  if (route.view === "session") await act(async () => { pageNavigation.navigate!({ ...route, entry: "conversation" }); });
  act(() => invalidateTargets({ ...targets, replacement }));
  expect(JSON.parse(screen.getByRole("status", { name: "页面参数" }).textContent!)).toEqual(replacement);
  await act(async () => { fireEvent.click(screen.getByRole("button", { name: "返回上一页" })); });
  expect(screen.getByRole("status", { name: "当前页面" }).textContent).toBe("overview");
  await act(async () => { fireEvent.click(screen.getByRole("button", { name: "前进到下一页" })); });
  expect(JSON.parse(screen.getByRole("status", { name: "页面参数" }).textContent!)).toEqual(replacement);
  await act(async () => { fireEvent.click(screen.getByRole("button", { name: "运行工具" })); });
  await act(async () => { fireEvent.click(screen.getByRole("button", { name: section })); });
  expect(JSON.parse(screen.getByRole("status", { name: "页面参数" }).textContent!)).toEqual(replacement);
});

it("prunes deleted targets while keeping an unrelated current page and rejects late title loads", async () => {
  let resolve!: (value: Awaited<ReturnType<typeof api.getSessionDetail>>) => void;
  vi.mocked(api.getSessionDetail).mockImplementation(() => new Promise(done => { resolve = done; }));
  render(<AppShell />);
  await act(async () => { pageNavigation.navigate!({ view: "session", sessionId: "pending-delete" }); });
  await act(async () => { fireEvent.click(screen.getByRole("button", { name: "项目" })); });
  act(() => invalidateTargets({ sessionIds: ["pending-delete"] }));
  await act(async () => resolve({ session: { id: "pending-delete", title: "Old", agent: "codex" } } as never));
  expect(screen.getByRole("status", { name: "当前页面" }).textContent).toBe("projects");
});

it("removes a replaced terminal from earlier history while retaining the new terminal", async () => {
  render(<AppShell />);
  await act(async () => { pageNavigation.navigate!({ view: "terminal", terminalId: "old" }); });
  const replacement: Route = { view: "terminal", terminalId: "new" };
  act(() => { pageNavigation.navigate!(replacement); invalidateTargets({ terminalIds: ["old"], replacement }); });
  await act(async () => { fireEvent.click(screen.getByRole("button", { name: "返回上一页" })); });
  expect(screen.getByRole("status", { name: "当前页面" }).textContent).toBe("overview");
  await act(async () => { fireEvent.click(screen.getByRole("button", { name: "前进到下一页" })); });
  expect(JSON.parse(screen.getByRole("status", { name: "页面参数" }).textContent!)).toEqual(replacement);
});

it("keeps the old page visible with delayed progress until the first board list is ready", async () => {
  let finish!: (rows: Awaited<ReturnType<typeof api.listProjectCards>>) => void;
  vi.mocked(api.listProjectCards).mockImplementation(() => new Promise(resolve => { finish = resolve; }));
  render(<AppShell />);
  await act(async () => { fireEvent.click(screen.getByRole("button", { name: "项目" })); });
  expect(screen.getByRole("status", { name: "当前页面" }).textContent).toBe("overview");
  expect(screen.queryByRole("status", { name: "正在打开页面" })).toBeNull();
  await screen.findByRole("status", { name: "正在打开页面" });
  await act(async () => { finish([]); });
  expect(screen.getByRole("status", { name: "当前页面" }).textContent).toBe("projects");
  expect(screen.queryByRole("status", { name: "正在打开页面" })).toBeNull();
});

it("clears pending feedback when an unopened destination is removed", async () => {
  vi.mocked(api.getProjectDetail).mockImplementationOnce(() => new Promise(() => {}));
  render(<AppShell />);
  await act(async () => { pageNavigation.navigate!({ view: "project", projectId: "pending" }); });
  await screen.findByRole("status", { name: "正在打开页面" });
  act(() => invalidateTargets({ projectIds: ["pending"] }));
  expect(screen.queryByRole("status", { name: "正在打开页面" })).toBeNull();
  expect(screen.getByRole("status", { name: "当前页面" }).textContent).toBe("overview");
});

it("retains a usable page after a failed initial list read and supports a fresh navigation attempt", async () => {
  vi.mocked(api.listProjectCards).mockRejectedValueOnce(new Error("无法读取项目"));
  render(<AppShell />);
  await act(async () => { fireEvent.click(screen.getByRole("button", { name: "项目" })); });
  expect(screen.getByRole("status", { name: "当前页面" }).textContent).toBe("overview");
  expect(screen.queryByRole("status", { name: "正在打开页面" })).toBeNull();
  await act(async () => { fireEvent.click(screen.getByRole("button", { name: "项目" })); });
  expect(screen.getByRole("status", { name: "当前页面" }).textContent).toBe("projects");
});

it("adds and authorizes another computer without replacing the active desktop draft or navigation", async () => {
  const { desktopProvider } = await import("../features/workspaces/desktop");
  const { createMobileApi } = await import("../mobile/api");
  const origin = "https://studio.lab.ts.net";
  let authorized = false;
  const discover = vi.spyOn(desktopProvider, "discover").mockResolvedValue([origin]);
  const connect = vi.spyOn(desktopProvider, "connect").mockReturnValue(createMobileApi(async <T,>(path: string) => {
    if (path === "/discover") return { service: "noending", version: 1 } as T;
    if (path === "/access") authorized = true;
    if (path === "/status" || path === "/access") return {
      authorized, pairing_state: authorized ? "approved" : "none", device_id: authorized ? "a" : null, device_name: "computer",
    } as T;
    return [] as T;
  }, origin));
  try {
    await openNewSession();
    fireEvent.change(screen.getByLabelText("会话草稿"), { target: { value: "继续编辑" } });
    fireEvent.click(screen.getByRole("button", { name: "互联工作区" }));
    fireEvent.click(await screen.findByRole("button", { name: /studio.lab.ts.net/ }));
    fireEvent.click(await screen.findByRole("button", { name: "申请访问" }));
    await waitFor(() => expect(showToast).toHaveBeenCalledWith(expect.stringContaining("已连接 studio")));
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(screen.getByLabelText("会话草稿")).toHaveProperty("value", "继续编辑");
    expect(screen.getByRole("status", { name: "当前页面" }).textContent).toBe("new-session");
    expect(modulePreparation).not.toHaveBeenCalledWith(expect.objectContaining({ view: "linked" }));
  } finally {
    discover.mockRestore();
    connect.mockRestore();
  }
});
