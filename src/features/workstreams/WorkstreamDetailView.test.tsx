import { invoke } from "@tauri-apps/api/core";
import { clearReadResources } from "../../hooks/readResource";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import WorkstreamDetailView from "./WorkstreamDetailView";
import { taskOverview } from "./taskSpace";
import { api } from "../../api";
import { viewState } from "../../hooks/useViewState";
import type { ProjectCardData } from "../../types";

// 只覆盖「页面把编辑入口收敛到弹窗」；命令怎么走由 WorkstreamFormModal.test.tsx 覆盖。
vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));
vi.mock("../../api", () => ({
  api: {
    taskRead:vi.fn(), taskWrite:vi.fn().mockResolvedValue({}),
    getOperationStatus: vi.fn().mockResolvedValue([]),
    getSessionTerminalStates: vi.fn(async (ids: string[]) => Object.fromEntries(ids.map(id => [id, { available: true, reason: null }]))),
    getToolStatus: vi.fn().mockResolvedValue({}),
    continueSessionDesktop: vi.fn().mockResolvedValue({ uri: "x://y", note: "已打开" }),
    getDefaultTool: vi.fn().mockResolvedValue(null),
    probeWorkspacePath: vi.fn().mockResolvedValue(null),
    listRecentWorkspacePaths: vi.fn().mockResolvedValue([]),
    taskProjects: vi.fn().mockResolvedValue([]),
    listProjectCards: vi.fn().mockResolvedValue([]),
    deleteWorkstreamPermanently: vi.fn().mockResolvedValue(undefined),
  },
}));

beforeEach(() => {
  clearReadResources();
  viewState.clear(); localStorage.clear();
  vi.mocked(api.taskRead).mockReset().mockResolvedValue(context());
});
afterEach(() => {
  cleanup();
  vi.clearAllMocks();
});

function context() {
  return {
      id: "w1",
      title: "接口设计",
      description: "整理 API 设计",
      visibility: "normal",
      created_at: "2026-09-21T00:00:00+00:00",
      updated_at: "2026-09-21T00:00:00+00:00",
    items:[],dispatches:[],activities:[],can_manage:true,version:3,status:"active",
    projects: [{id:"pr",name:"Main"}],
  };
}

async function renderDetail(navigate = vi.fn()) {
  vi.mocked(api.taskRead).mockResolvedValue(context());
  render(<WorkstreamDetailView workstreamId="w1" navigate={navigate} goBack={vi.fn()} />);
  await screen.findByText("需求与验收标准");
  return navigate;
}

it("shows the task identity and copies its full ID", async () => {
  const originalClipboard = navigator.clipboard;
  const writeText = vi.fn().mockResolvedValue(undefined);
  Object.defineProperty(navigator, "clipboard", { configurable: true, value: { writeText } });
  try {
    const navigate = vi.fn();
    render(<WorkstreamDetailView workstreamId="w1" navigate={navigate} goBack={vi.fn()} />);
    const toggle = await screen.findByRole("button", { name: "标识信息" });
    expect(toggle.getAttribute("aria-expanded")).toBe("false");
    fireEvent.click(toggle);
    const info = toggle.closest("section")!;
    expect(screen.queryByRole("region", { name: "关注者列表" })).toBeNull();
    within(info).getByText("任务 ID");
    within(info).getByText("w1");
    fireEvent.click(within(info).getByRole("button", { name: "复制任务 ID" }));
    await waitFor(() => expect(writeText).toHaveBeenCalledWith("w1"));
    within(info).getByRole("button", { name: "已复制" });
  } finally {
    Object.defineProperty(navigator, "clipboard", { configurable: true, value: originalClipboard });
  }
});

it("prefills the edit form with the current task and its linked project", async () => {
  await renderDetail();
  await act(async () => { fireEvent.click(screen.getByRole("button", { name: "编辑任务" })); });

  const dialog = screen.getByRole("dialog", { name: "编辑任务" });
  screen.getByDisplayValue("接口设计");
  screen.getByDisplayValue("整理 API 设计");
  within(dialog).getByText("Main");
  screen.getByRole("button", { name: "保存" });
  screen.getByRole("button", { name: "添加关联项目" });
});

it("offers unarchive and permanent delete in the archived task menu", async () => {
  const ctx = context();
  ctx.visibility = "archived";
  vi.mocked(api.taskRead).mockResolvedValue(ctx);
  render(<WorkstreamDetailView workstreamId="w1" navigate={vi.fn()} goBack={vi.fn()} />);
  await screen.findByText("需求与验收标准");

  fireEvent.click(screen.getByRole("button", { name: "更多操作" }));
  const unarchiveBtn = screen.getByRole("menuitem", { name: "取消归档" });
  const deleteBtn = screen.getByRole("menuitem", { name: "永久删除" });
  expect(unarchiveBtn).toBeDefined();
  expect(deleteBtn).toBeDefined();

  // Clicking delete opens permanent delete modal without text confirmation input
  fireEvent.click(deleteBtn);
  const dialog = screen.getByRole("dialog", { name: "永久删除这项任务？" });
  expect(dialog).toBeDefined();
  expect(within(dialog).queryByRole("textbox")).toBeNull();
  within(dialog).getByText(/确定要永久删除/);

  // Directly clickable without typing title
  const confirmBtn = within(dialog).getByRole("button", { name: "永久删除" });
  expect((confirmBtn as HTMLButtonElement).disabled).toBe(false);
  fireEvent.click(confirmBtn);
  await waitFor(() => expect(api.deleteWorkstreamPermanently).toHaveBeenCalledWith("w1"));
});

it("allows associating projects directly from task detail page", async () => {
  const p1 = { id: "pr", name: "Main" } as any;
  const p2 = { id: "p2", name: "后端服务" } as any;
  vi.mocked(api.listProjectCards).mockResolvedValue([p1, p2, {...p1,id:"internal",name:"Mora",is_agent:true}]);
  await renderDetail();
  fireEvent.click(screen.getByRole("button", { name: "关联项目" }));
  const dialog = screen.getByRole("dialog", { name: "选择关联项目" });
  const checkboxMain = await within(dialog).findByRole("checkbox", { name: "Main" });
  fireEvent.click(within(dialog).getByRole("checkbox", {name:"Mora"}));
  const checkboxBackend = within(dialog).getByRole("checkbox", { name: "后端服务" });
  expect(checkboxMain).toHaveProperty("checked", true);
  expect(checkboxBackend).toHaveProperty("checked", false);
  fireEvent.click(checkboxBackend);
  expect(checkboxBackend).toHaveProperty("checked", true);
  fireEvent.click(within(dialog).getByRole("button", { name: "确定" }));
  await waitFor(() => expect(api.taskWrite).toHaveBeenCalledWith("task_update",{task_id:"w1",version:3,project_ids:["pr","internal","p2"]},expect.any(String)));
  expect(screen.queryByRole("dialog", { name: "选择关联项目" })).toBeNull();
});

function twoItems() {
  const rows = ["检查配置", "复测同步"].map((title, i) => ({
    id: "item-" + i, title, status: i ? "review" : "active", blocked: !i, revision: 1, self_completed: false,
  }));
  return { ...context(), items: rows };
}

it("refreshes only the latest item progress without a revision change and keeps mail separate", async () => {
  const task = context();
  const item = { id: "one", title: "核对接口", status: "active", revision: 2, blocked: false, self_completed: false };
  const round = {
    id: "current", round: 1, item_id: item.id, active: true, delivery: "delivered", feedback: "none",
    target_session_id: "worker", sender_session_id: "lead", created_at: task.created_at,
    accepted_at: task.created_at, instruction: "检查请求和响应",
  };
  const first = { message: "核对请求参数", updated_at: "2026-09-21T12:10:01" };
  const latest = { message: "核对响应字段", updated_at: "2026-09-21T12:10:12" };
  function snapshot(progress?: typeof first, submitted = false) {
    const review = { message_id: "submission", body: "已核对接口", feedback: "review", late: false, created_at: task.created_at };
    return { ...task, items: [{ ...item, status: submitted ? "review" : "active", progress }],
      dispatches: [submitted ? { ...round, feedback: "replied", replies: [review] } : round] };
  }
  async function refresh(data: ReturnType<typeof snapshot>) {
    vi.mocked(api.taskRead).mockResolvedValue(data);
    await act(async () => { fireEvent(window, new Event("focus")); });
  }
  vi.mocked(api.taskRead).mockResolvedValue(snapshot(first));
  render(<WorkstreamDetailView workstreamId="w1" navigate={vi.fn()} goBack={vi.fn()} />);
  const panel = within(await screen.findByRole("region", { name: "事项详情" }));
  panel.getByText(first.message);
  const history = within(panel.getByRole("region", { name: "执行轮次" }));
  history.getByText("检查请求和响应");
  expect(panel.queryByText(/验收或打回/)).toBeNull();
  await refresh(snapshot(latest));
  expect(screen.queryByText(first.message)).toBeNull();
  expect(screen.getAllByText(latest.message)).toHaveLength(1);
  const progress = within(panel.getByRole("region", { name: "最新进度" }));
  progress.getByText(latest.message);
  expect(progress.getByText("2026-09-21 12:10:12")).toHaveProperty("dateTime", latest.updated_at);
  expect(history.queryByText(latest.message)).toBeNull();
  expect(JSON.stringify(localStorage)).not.toContain(latest.message);
  await refresh(snapshot());
  expect(panel.queryByRole("region", { name: "最新进度" })).toBeNull();
  await refresh(snapshot(latest, true));
  history.getByText("已核对接口");
  panel.getByText(/验收或打回/);
  expect(screen.queryByText(latest.message)).toBeNull();
  expect(api.taskWrite).not.toHaveBeenCalled();
});

it("keeps the list and both panel scroll positions while switching items, hiding and refreshing", async () => {
  vi.mocked(api.taskRead).mockResolvedValue(twoItems());
  render(<WorkstreamDetailView workstreamId="w1" navigate={vi.fn()} goBack={vi.fn()} />);
  const list = await screen.findByRole("region", { name: "任务事项列表" });
  list.scrollTop = 39;
  fireEvent.click(within(list).getByRole("button", { name: /复测同步/ }));
  const item = screen.getByRole("region", { name: "事项详情" });
  expect(within(item).getByText("复测同步")).toBeTruthy();
  expect(screen.queryByRole("dialog")).toBeNull();
  const scroll = item.parentElement!;
  scroll.scrollTop = 88;
  fireEvent.click(screen.getByRole("button", { name: "资料" }));
  const info = screen.getByRole("region", { name: "任务信息" }).parentElement!;
  info.scrollTop = 22;
  fireEvent.click(screen.getByRole("button", { name: "收起详情栏" }));
  fireEvent.click(screen.getByRole("button", { name: "展开详情栏" }));
  expect(screen.getByRole("button", { name: "资料", pressed: true })).toBeTruthy();
  expect(info.scrollTop).toBe(22);
  fireEvent.click(screen.getByRole("button", { name: "事项" }));
  expect(screen.getByRole("region", { name: "事项详情" })).toBe(item);
  expect(scroll.scrollTop).toBe(88);
  fireEvent.click(screen.getByRole("button", { name: "收起详情栏" }));
  fireEvent.click(within(list).getByRole("button", { name: /检查配置/ }));
  expect(screen.getByRole("button", { name: "事项", pressed: true })).toBeTruthy();
  expect(scroll.scrollTop).toBe(0);
  expect(screen.getByRole("region", { name: "任务事项列表" })).toBe(list);
  expect(list.scrollTop).toBe(39);
  const updated = twoItems();
  updated.items.reverse();
  Object.assign(updated.items[1], {status:"completed", blocked:false, self_completed:true, revision:2});
  vi.mocked(api.taskRead).mockResolvedValue(updated);
  fireEvent(window, new Event("focus"));
  expect(await within(scroll).findByText("负责人自办")).toBeTruthy();
  expect(within(scroll).getByText("检查配置")).toBeTruthy();
  expect(list.scrollTop).toBe(39);
});

it.each(["before", "after"])("respects manual selection %s the missing overview target arrives", async timing => {
  const fresh = twoItems();
  vi.mocked(api.taskRead).mockResolvedValueOnce({ ...fresh, items: fresh.items.slice(0, 1) });
  await taskOverview.ensure("w1");
  let release!: (snapshot: typeof fresh) => void;
  vi.mocked(api.taskRead).mockReturnValueOnce(new Promise(resolve => { release = resolve; }));
  render(<WorkstreamDetailView workstreamId="w1" navigate={vi.fn()} goBack={vi.fn()} itemId="item-1" />);
  const list = within(screen.getByRole("region", { name: "任务事项列表" }));
  list.getByRole("button", { name: /检查配置/, pressed: true });
  expect(list.queryByRole("button", { name: /复测同步/ })).toBeNull();

  const selectFirst = () => fireEvent.click(list.getByRole("button", { name: /检查配置/ }));
  if (timing === "before") selectFirst();
  await act(async () => { release(fresh); });
  list.getByRole("button", { name: /复测同步/, pressed: timing === "after" });
  const detail = () => within(screen.getByRole("region", { name: "事项详情" }));
  if (timing === "after") {
    detail().getByText("复测同步");
    selectFirst();
  }
  detail().getByText("检查配置");
  const updated = twoItems();
  updated.items[1].title = "复测同步已更新";
  vi.mocked(api.taskRead).mockResolvedValue(updated);
  fireEvent(window, new Event("focus"));
  await list.findByText("复测同步已更新");
  detail().getByText("检查配置");
});

it("opens a narrow deep link as a standalone item and returns without changing the split preference", async () => {
  const width = vi.spyOn(HTMLElement.prototype, "clientWidth", "get").mockReturnValue(410);
  try {
    viewState.set("details.task.panel", false);
    vi.mocked(api.taskRead).mockResolvedValue(twoItems());
    render(<WorkstreamDetailView workstreamId="w1" navigate={vi.fn()} goBack={vi.fn()} itemId="item-1" />);
    const panel = await screen.findByRole("region", { name: "事项详情" });
    expect(within(panel).getByText("复测同步")).toBeTruthy();
    expect(screen.queryByRole("separator", { name: "详情栏宽度" })).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "返回主区" }));
    expect(screen.queryByRole("region", { name: "事项详情" })).toBeNull();
    expect(screen.getByRole("region", { name: "任务事项列表" })).toBeTruthy();
    expect(viewState.get("details.task.panel")).toBe(false);
  } finally {
    width.mockRestore();
  }
});

it("keeps a same-name peer project out of local navigation and allows explicit removal", async () => {
  const navigate = vi.fn();
  const local = { id: "pr", name: "Main" };
  const remote = { id: "peer:desk:pr", name: "Main", workspace: "工作站" };
  vi.mocked(api.taskRead).mockResolvedValue({ ...context(), projects: [local, remote] });
  vi.mocked(api.listProjectCards).mockResolvedValue([{ ...local } as ProjectCardData]);
  render(<WorkstreamDetailView workstreamId="w1" navigate={navigate} goBack={vi.fn()} />);
  const rows = within(await screen.findByRole("region", { name: "关联项目列表" }));
  expect(rows.getAllByText("Main")).toHaveLength(2);
  expect(rows.getByRole("img", { name: "来自 工作站" })).toBeTruthy();
  fireEvent.click(rows.getByRole("button"));
  expect(navigate).toHaveBeenCalledWith({ view: "project", projectId: "pr", initialTitle: "Main" });
  fireEvent.click(screen.getByRole("button", { name: "关联项目" }));
  const dialog = within(screen.getByRole("dialog", { name: "选择关联项目" }));
  await dialog.findByRole("checkbox", { name: "Main" });
  const peer = dialog.getByRole("checkbox", { name: "Main · 工作站" });
  expect(peer).toHaveProperty("checked", true);
  fireEvent.click(peer);
  fireEvent.click(dialog.getByRole("button", { name: "确定" }));
  await waitFor(() => expect(api.taskWrite).toHaveBeenCalledWith("task_update",
    {task_id:"w1", version:3, project_ids:["pr"]}, expect.any(String)));
});

it("resets the item pane on filter changes without moving keyboard focus into it", async () => {
  vi.mocked(api.taskRead).mockResolvedValue(twoItems());
  render(<WorkstreamDetailView workstreamId="w1" navigate={vi.fn()} goBack={vi.fn()} />);
  const panel = (await screen.findByRole("region", { name: "事项详情" })).parentElement!;
  within(panel).getByText("检查配置");
  panel.scrollTop = 640;
  const filter = screen.getByRole("button", { name: /筛选事项/ });
  fireEvent.click(filter);
  fireEvent.click(screen.getByRole("option", { name: "待验收 1" }));
  within(panel).getByText("复测同步");
  expect(panel.scrollTop).toBe(0);
  expect(document.activeElement).toBe(filter);
});

it("keeps task requirements visible beside an item and confirms archival", async () => {
  vi.mocked(api.taskRead).mockResolvedValue(twoItems());
  render(<WorkstreamDetailView workstreamId="w1" navigate={vi.fn()} goBack={vi.fn()} />);
  await screen.findByRole("region", { name: "事项详情" });
  screen.getByRole("region", { name: "任务描述内容" });
  fireEvent.click(screen.getByRole("button", { name: "更多操作" }));
  fireEvent.click(screen.getByRole("menuitem", { name: "归档" }));
  const modal = within(screen.getByRole("dialog", { name: "归档任务？" }));
  modal.getByText(/撤销待发调度/);
  fireEvent.click(modal.getByRole("button", { name: "取消" }));
  expect(api.taskWrite).not.toHaveBeenCalled();
});

it("allows editing agent associations and opens the linked agent project", async () => {
  const navigate = vi.fn();
  const project = {id:"agent-p",name:"Mora",is_agent:true};
  vi.mocked(api.taskRead).mockResolvedValue({...context(), projects:[project]});
  vi.mocked(api.listProjectCards).mockResolvedValue([]);
  render(<WorkstreamDetailView workstreamId="w1" navigate={navigate} goBack={vi.fn()} />);
  const rows=within(await screen.findByRole("region",{name:"关联项目列表"}));
  screen.getByRole("button",{name:"关联项目"});
  fireEvent.click(rows.getByRole("button",{name:"Mora"}));
  expect(navigate).toHaveBeenCalledWith({view:"project",projectId:"agent-p",initialTitle:"Mora",fromAgents:true});
  fireEvent.click(screen.getByRole("button",{name:"编辑任务"}));
  const modal=within(screen.getByRole("dialog",{name:"编辑任务"}));
  expect(modal.getByText("Mora")).toBeTruthy();
  modal.getByRole("button",{name:"添加关联项目"});
  modal.getByRole("button",{name:"移除项目 Mora"});
  fireEvent.change(modal.getByRole("textbox",{name:"标题"}),{target:{value:"新题目"}});
  fireEvent.click(modal.getByRole("button",{name:"保存"}));
  await waitFor(()=>expect(api.taskWrite).toHaveBeenCalledWith("task_update",
    {task_id:"w1",version:3,title:"新题目"},expect.any(String)));
});

it("shows unresolved item cleanup without a task branch", async () => {
  vi.mocked(api.taskRead).mockResolvedValue({...context(), cleanup_issue:"有未跟踪或忽略的文件"});
  render(<WorkstreamDetailView workstreamId="w1" navigate={vi.fn()} goBack={vi.fn()} />);
  const area = within(await screen.findByRole("region", { name:"开发分支" }));
  area.getByText("工作树清理受阻");
  area.getByText("有未跟踪或忽略的文件");
});

it("keeps externally removed branches visible without offering stale actions", async () => {
  vi.mocked(api.taskRead).mockResolvedValue({...context(), development:[
    {project_id:"pr", branch:"feature", target:"main", state:"removed", external_removed:true},
    {project_id:"pr", branch:"previous", target:"main", state:"merged", external_removed:true, merged_head:"abcd12345678"},
  ]});
  render(<WorkstreamDetailView workstreamId="w1" navigate={vi.fn()} goBack={vi.fn()} />);
  const area = within(await screen.findByRole("region", {name:"开发分支"}));
  area.getByText("合入未核实");
  area.getByText(/已核实提交 abcd1234 合入/);
  expect(area.queryByRole("button")).toBeNull();
});

it("checks merge conflicts on demand, retries an error and opens only the registered local root", async () => {
  const branch = { project_id:"pr", branch:"feature/api", target:"main", root_id:"wp", path:"/dev/api",
    state:"pending_merge", cleanup_status:"occupied", ahead:2, behind:1, dirty:true };
  const navigate = vi.fn();
  vi.mocked(api.taskRead).mockResolvedValue({...context(), development:[branch,
    {...branch, project_id:"peer:test:x", branch:"foreign", path:"/foreign",root_id:"unknown"}]});
  vi.mocked(invoke).mockRejectedValueOnce(new Error("检查失败"))
    .mockResolvedValueOnce({...branch,state:"conflict",cleanup_status:undefined,reason:"同一行存在修改"});
  render(<WorkstreamDetailView workstreamId="w1" navigate={navigate} goBack={vi.fn()} />);
  const area = within(await screen.findByRole("region", { name:"开发分支" }));
  area.getByTitle("feature/api → main");
  expect(area.getAllByText("目录被占用")).toHaveLength(2);
  expect(area.queryByText("待合并")).toBeNull();
  within(area.getByRole("button", {name:"在文件面板查看 feature/api"})).getByText("领先 2 · 落后 1 · 有未提交修改");
  expect(area.queryByText("/foreign")).toBeNull();
  expect(invoke).not.toHaveBeenCalled();
  const check = area.getByRole("button", {name:"检查冲突"});
  fireEvent.click(check);
  expect((await area.findByRole("alert")).textContent).toContain("检查失败");
  fireEvent.click(check);
  await area.findByText("合并冲突");
  area.getByText("同一行存在修改");
  expect(invoke).toHaveBeenCalledWith("check_task_merge", {taskId:"w1", projectId:"pr"});
  fireEvent.click(area.getByRole("button", {name:"在文件面板查看 feature/api"}));
  expect(navigate).toHaveBeenCalledWith({view:"project", projectId:"pr", initialTitle:"Main",fileRootId:"wp"});
});
