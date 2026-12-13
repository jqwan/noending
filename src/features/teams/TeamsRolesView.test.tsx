import { useEffect, useState } from "react";
import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeAll, beforeEach, expect, it, vi } from "vitest";
import { api } from "../../api";
import { EVT_REMOVED, removedTargets, type RemovedTargets } from "../../app/removedTargets";
import Router, { prepareRouteModule } from "../../app/Router";
import type { Route } from "../../app/routes";
import { clearReadResources } from "../../hooks/readResource";
import { viewState } from "../../hooks/useViewState";
import type { ScheduleTemplate, Team, TeamPosition } from "../../types";
import TeamDetailView from "./TeamDetailView";
import TargetAppointmentSection from "./TargetAppointmentSection";

vi.mock("../../api", () => ({ api: {
  listTeams: vi.fn(), getTeam: vi.fn(), changeTeam: vi.fn(),
  listTeamAgents: vi.fn(),
  listScheduleTemplates: vi.fn(), saveScheduleTemplate: vi.fn(), deleteScheduleTemplate: vi.fn(),
  listAgentTemplates: vi.fn(), saveAgentTemplate: vi.fn(), deleteAgentTemplate: vi.fn(),
} }));

function position(id: string, kind: TeamPosition["kind"], name: string, fields: Partial<TeamPosition> = {}): TeamPosition {
  return { id, kind, name, target_id: null, members: [], revision: "v1",
    description: "", prompt: "", ...fields };
}

function Workspace({ initialRoute }: { initialRoute: Route }) {
  const [route, setRoute] = useState(initialRoute);
  useEffect(() => {
    const replace = (event: Event) => {
      const { replacement } = (event as CustomEvent<RemovedTargets>).detail;
      if (replacement) setRoute(replacement);
    };
    window.addEventListener(EVT_REMOVED, replace);
    return () => window.removeEventListener(EVT_REMOVED, replace);
  }, []);
  return <Router route={route} navigate={setRoute} goBack={() => {}} actionSeq={0} />;
}

beforeAll(() => prepareRouteModule({ view: "team-roles" }));

beforeEach(() => {
  vi.resetAllMocks(); clearReadResources(); viewState.clear(); localStorage.clear();
  removedTargets.scheduleTemplates.clear();
  removedTargets.agentTemplates.clear();
  vi.mocked(api.listTeams).mockResolvedValue({ teams: [], unreadable_teams: [] });
  vi.mocked(api.listTeamAgents).mockResolvedValue([]);
});
afterEach(cleanup);

it("creates and deletes an instruction template from the team board", async () => {
  vi.mocked(api.listTeams).mockResolvedValue({ teams: [{
    id: "team", revision: "1", name: "发布组", description: "", guidelines: "", member_ids: [], positions: [],
  }], unreadable_teams: [] });
  let scheduled: ScheduleTemplate[] = [];
  vi.mocked(api.listScheduleTemplates).mockImplementation(async () => [...scheduled]);
  vi.mocked(api.saveScheduleTemplate).mockImplementation(async (_id, definition) => {
    scheduled.push({ id: "daily-review", definition });
    return "daily-review";
  });
  vi.mocked(api.deleteScheduleTemplate).mockImplementation(async id => {
    scheduled = scheduled.filter(row => row.id !== id);
  });
  render(<Workspace initialRoute={{ view: "team-roles" }} />);
  const heading = await screen.findByRole("heading", { name: "发布组" });
  const tabs = within(screen.getByRole("group", { name: "团队与模板子页" }));
  expect(tabs.getAllByRole("button").map(tab => tab.getAttribute("aria-label"))).toEqual(["团队", "指令模板", "智能体模板"]);
  const instructions = tabs.getByRole("button", { name: "指令模板", pressed: false });
  instructions.focus();
  fireEvent.click(instructions);
  expect(screen.getByRole("heading", { name: "团队与模板" })).toBe(heading);
  expect(screen.getByRole("button", { name: "指令模板", pressed: true })).toBe(instructions);
  expect(document.activeElement).toBe(instructions);
  await screen.findByText("还没有指令模板");

  fireEvent.click(screen.getByRole("button", { name: "新建指令模板" }));
  const editor = within(screen.getByRole("dialog", { name: "新建指令模板" }));
  fireEvent.change(editor.getByRole("textbox", { name: "名称" }), { target: { value: "核对进展" } });
  fireEvent.change(editor.getByRole("textbox", { name: "提示词" }), { target: { value: "检查今天的交付。" } });
  fireEvent.click(editor.getByRole("button", { name: "保存" }));
  await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  fireEvent.click(await screen.findByRole("button", { name: "核对进展" }));
  await screen.findByRole("heading", { name: "核对进展" });
  expect(screen.getByText("检查今天的交付。")).toBeTruthy();

  fireEvent.click(screen.getByRole("button", { name: "删除指令模板" }));
  fireEvent.click(screen.getByRole("button", { name: "确认删除模板" }));
  await screen.findByText("还没有指令模板");
  expect(api.deleteScheduleTemplate).toHaveBeenCalledWith("daily-review");
  expect(screen.getByRole("button", { name: "指令模板", pressed: true })).toBeTruthy();
});

it("manages archive documents including AGENTS.md in the agent templates tab", async () => {
  let templates: Awaited<ReturnType<typeof api.listAgentTemplates>>["templates"] = [];
  vi.mocked(api.listAgentTemplates).mockImplementation(async () => ({ templates, unreadable_templates: [] }));
  vi.mocked(api.saveAgentTemplate).mockImplementation(async (input, version) => {
    const saved = { ...input, id: "review", revision: version ? "v2" : "v1" };
    templates = [saved];
    return saved;
  });
  vi.mocked(api.deleteAgentTemplate).mockImplementation(async () => { templates = []; });
  render(<Workspace initialRoute={{ view: "team-roles" }} />);
  fireEvent.click(await screen.findByRole("button", { name: "智能体模板" }));
  await screen.findByText("还没有智能体模板。");

  fireEvent.click(screen.getByRole("button", { name: "新建智能体模板" }));
  const form = within(screen.getByRole("dialog", { name: "新建智能体模板" }));
  fireEvent.change(form.getByRole("textbox", { name: "模板名称" }), { target: { value: "验收模板" } });
  const specialty = form.getByRole("textbox", { name: "职业专长" });
  fireEvent.change(specialty, { target: { value: "字".repeat(81) } });
  expect(form.getByRole("button", { name: "保存" })).toHaveProperty("disabled", true);
  fireEvent.change(specialty, { target: { value: "质量与回归验证" } });
  const documents = { "AGENTS.md": "按验收清单工作", "SOUL.md": "谨慎核对", "HEARTBEAT.md": "查看到期任务",
    "USER.md": "先给结论", "PEERS.md": "按智能体 ID 记录合作印象", "名片简介": "我负责验收" };
  for (const [filename, text] of Object.entries(documents)) {
    fireEvent.change(form.getByRole("textbox", { name: filename }), { target: { value: text } });
  }
  fireEvent.click(form.getByRole("button", { name: "保存" }));
  await screen.findByRole("heading", { name: "验收模板" });
  expect(within(screen.getByRole("region", { name: "AGENTS.md" })).getByText("按验收清单工作")).toBeTruthy();
  expect(within(screen.getByRole("region", { name: "PEERS.md" })).getByText(documents["PEERS.md"])).toBeTruthy();

  fireEvent.click(screen.getByRole("button", { name: "编辑智能体模板" }));
  const edit = within(screen.getByRole("dialog", { name: "编辑智能体模板" }));
  expect(edit.getByRole("textbox", { name: "职业专长" })).toHaveProperty("value", "质量与回归验证");
  expect(edit.getByRole("textbox", { name: "USER.md" })).toHaveProperty("value", documents["USER.md"]);
  expect(edit.getByRole("textbox", { name: "PEERS.md" })).toHaveProperty("value", documents["PEERS.md"]);
  expect(edit.getByRole("textbox", { name: "名片简介" })).toHaveProperty("value", "我负责验收");
  fireEvent.change(edit.getByRole("textbox", { name: "名片简介" }), { target: { value: "我验收发布交付" } });
  fireEvent.click(edit.getByRole("button", { name: "保存" }));
  await screen.findByText("我验收发布交付");
  fireEvent.click(screen.getByRole("button", { name: "删除智能体模板" }));
  fireEvent.click(screen.getByRole("button", { name: "确认删除模板" }));
  await screen.findByText("还没有智能体模板。");
  expect(api.deleteAgentTemplate).toHaveBeenCalledWith({ id: "review", revision: "v2" });
});

it("adds a member by specialty, assigns from their profile, retains membership on dismissal, then removes it explicitly", async () => {
  let team: Team = {
    id: "team", revision: "r0", name: "发布组", description: "", guidelines: "", member_ids: [],
    positions: [position("review", "task_lead", "发布验收", { target_id: "release", prompt: "检查交付记录" })],
  };
  let revision = 0;
  const reviewer = { id: "reviewer", name: "小诺", project_id: "review-project", archived: false, specialty: "测试与验收" };
  vi.mocked(api.listTeamAgents).mockResolvedValue([reviewer, { ...reviewer, id: "archived", name: "旧成员", archived: true }]);
  vi.mocked(api.listTeams).mockImplementation(async () => ({ teams: [team], unreadable_teams: [] }));
  vi.mocked(api.changeTeam).mockImplementation(async (version, edit) => {
    if (team.revision !== version.revision) throw new Error("团队已变化");
    if (edit.action === "add_member") team.member_ids = [edit.agent_id];
    if (edit.action === "remove_member") team.member_ids = [];
    if (edit.action === "appoint" || edit.action === "dismiss") {
      team.positions = [{ ...team.positions[0], members: edit.action === "appoint" ? [edit.agent_id] : [] }];
    }
    team = { ...team, ...(edit.action === "update" && edit.input), revision: `r${++revision}` };
    return team;
  });

  render(<Workspace initialRoute={{ view: "team-roles" }} />);
  fireEvent.click(await screen.findByRole("button", { name: "编辑团队" }));
  expect(screen.getByRole("button", { name: "保存团队" })).toHaveProperty("disabled", true);
  fireEvent.change(screen.getByRole("textbox", { name: "团队名称" }), { target: { value: "发布与验收" } });
  fireEvent.change(screen.getByRole("textbox", { name: "团队目标" }), { target: { value: "交付前核对变更" } });
  fireEvent.change(screen.getByRole("textbox", { name: "协作约定" }), { target: { value: "登记交付记录" } });
  fireEvent.click(screen.getByRole("button", { name: "保存团队" }));
  await screen.findByRole("heading", { name: "发布与验收" });
  const goal = within(screen.getByRole("region", { name: "团队目标" }));
  expect(goal.getByRole("heading", { name: "团队目标" })).toBeTruthy();
  expect(goal.getByText("交付前核对变更")).toBeTruthy();
  expect(within(screen.getByRole("region", { name: "协作约定内容" })).getByText("登记交付记录")).toBeTruthy();
  expect(screen.getByRole("heading", { name: "成员（0）" })).toBeTruthy();

  fireEvent.click(screen.getByRole("button", { name: "添加团队成员" }));
  const picker = within(screen.getByRole("dialog", { name: "添加团队成员" }));
  const search = await picker.findByRole("textbox", { name: "搜索智能体" });
  fireEvent.change(search, { target: { value: "界面" } });
  expect(picker.getByText("没有匹配的智能体。")).toBeTruthy();
  fireEvent.change(search, { target: { value: "测试" } });
  expect(picker.queryByRole("radio", { name: "旧成员" })).toBeNull();
  fireEvent.click(picker.getByRole("radio", { name: reviewer.name }));
  fireEvent.click(picker.getByRole("button", { name: "添加成员" }));
  const roster = within(await screen.findByRole("region", { name: "团队成员" }));
  expect(roster.getByText(reviewer.specialty)).toBeTruthy();
  expect(api.changeTeam).toHaveBeenLastCalledWith({ id: "team", revision: "r1" }, { action: "add_member", agent_id: reviewer.id });
  fireEvent.click(screen.getByRole("button", { name: "添加团队成员" }));
  expect(await screen.findByText("暂无可添加的智能体。")).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: "取消" }));

  fireEvent.click(roster.getByRole("button", { name: "安排 小诺 的分工" }));
  fireEvent.click(screen.getByRole("radio", { name: "任务负责人 · 发布验收" }));
  expect(screen.queryByRole("region", { name: "原职位" })).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "确认任命" }));
  expect(await roster.findByText("任务负责人 · 发布验收")).toBeTruthy();
  expect(roster.getByRole("button", { name: "将 小诺 移出团队" })).toHaveProperty("disabled", true);
  expect(api.changeTeam).toHaveBeenLastCalledWith({ id: "team", revision: "r2" }, { action: "appoint", position_id: "review", agent_id: reviewer.id });
  fireEvent.click(screen.getByRole("button", { name: "任务负责人", expanded: false }));
  const seats = within(screen.getByRole("region", { name: "任务负责人列表" }));
  fireEvent.click(seats.getByRole("button", { name: "发布验收", expanded: false }));
  expect(seats.getByRole("region", { name: "发布验收提示词" }).textContent).toContain("检查交付记录");
  fireEvent.click(seats.getByRole("button", { name: "罢免 发布验收 的现任智能体" }));
  fireEvent.click(screen.getByRole("button", { name: "确认罢免" }));
  await seats.findByText("空缺");
  expect(roster.getByText(reviewer.specialty)).toBeTruthy();
  fireEvent.click(roster.getByRole("button", { name: "将 小诺 移出团队" }));
  fireEvent.click(screen.getByRole("button", { name: "确认移出" }));
  expect(await screen.findByRole("heading", { name: "成员（0）" })).toBeTruthy();
  expect(api.changeTeam).toHaveBeenLastCalledWith({ id: "team", revision: "r4" }, { action: "remove_member", agent_id: reviewer.id });
});

it("opens the singleton team with every type of position and links each lead to its target", async () => {
  const navigate = vi.fn();
  const { default: TeamsRolesView } = await import("./TeamsRolesView");
  vi.mocked(api.listTeams).mockResolvedValue({ teams: [{
    id: "team", revision: "r1", name: "发布组", description: "", guidelines: "交付前核对", member_ids: [],
    positions: [
      position("chief", "chief", "总负责人", { prompt: "协调跨项目工作" }),
      position("project", "project_lead", "NoEnding", { target_id: "p1" }),
      position("task", "task_lead", "文档", { target_id: "w1" }),
    ],
  }], unreadable_teams: [] });

  render(<TeamsRolesView navigate={navigate} />);
  await screen.findByRole("heading", { name: "发布组" });
  for (const title of ["总负责人", "成员（0）", "项目负责人", "任务负责人"]) {
    expect(screen.getByRole("heading", { name: title })).toBeTruthy();
  }
  expect(screen.queryByRole("heading", { name: /总务处|专项组/ })).toBeNull();
  expect(screen.queryByRole("button", { name: /新建.*职位/ })).toBeNull();
  expect(screen.queryByRole("region", { name: "项目负责人列表" })).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "项目负责人" }));
  fireEvent.click(screen.getByRole("button", { name: "任务负责人" }));
  for (const name of ["总负责人", "NoEnding", "文档"]) {
    expect(screen.getByRole("button", { name: `配置 ${name} 的档案权限（未开启）` })).toBeTruthy();
  }
  const chief = within(screen.getByRole("region", { name: "总负责人" }));
  expect(chief.getAllByText("总负责人")).toHaveLength(1);
  expect(chief.getByText("空缺")).toBeTruthy();
  expect(chief.getByRole("button", { name: "任命智能体到 总负责人" })).toBeTruthy();
  expect(chief.getByRole("button", { name: "编辑职位 总负责人" })).toBeTruthy();
  fireEvent.click(chief.getByRole("button", { name: "总负责人" }));
  expect(chief.getByRole("region", { name: "总负责人提示词" }).textContent).toContain("协调跨项目工作");
  expect(screen.getByText("交付前核对")).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: "职位权限" }));
  const permissions = within(screen.getByRole("region", { name: "固定职位权限" }));
  expect(permissions.getByText(/任免项目和任务负责人/)).toBeTruthy();
  expect(permissions.getByText(/为成员新建会话/)).toBeTruthy();
  expect(screen.queryByRole("button", { name: /新建团队|删除团队|编辑关联项目/ })).toBeNull();
  const project = within(screen.getByRole("region", { name: "项目负责人列表" }));
  const task = within(screen.getByRole("region", { name: "任务负责人列表" }));
  expect(project.getByText("空缺")).toBeTruthy();
  expect(task.getByText("空缺")).toBeTruthy();
  expect(project.getByRole("button", { name: "任命智能体到 NoEnding" })).toBeTruthy();
  expect(task.getByRole("button", { name: "任命智能体到 文档" })).toBeTruthy();
  expect(screen.queryByRole("button", { name: /委托任命/ })).toBeNull();
  fireEvent.click(project.getByRole("button", { name: "打开项目 NoEnding" }));
  expect(navigate).toHaveBeenLastCalledWith({ view: "project", projectId: "p1", initialTitle: "NoEnding" });
  fireEvent.click(task.getByRole("button", { name: "打开任务 文档" }));
  expect(navigate).toHaveBeenLastCalledWith({ view: "workstream", workstreamId: "w1", initialTitle: "文档" });
});

it("saves one position grant against the displayed team revision and warns before appointing its next holder", async () => {
  const seat = position("chief", "chief", "总负责人");
  const team: Team = { id: "team", revision: "r1", name: "工作区", description: "", guidelines: "", member_ids: [], positions: [seat] };
  vi.mocked(api.getTeam).mockResolvedValue(team);
  vi.mocked(api.changeTeam).mockResolvedValueOnce({
    ...team, revision: "r2", positions: [{ ...seat, file_permissions: { vault: true } }],
  }).mockRejectedValueOnce(new Error("团队已变化"));
  render(<TeamDetailView teamId={team.id} navigate={vi.fn()} />);
  const open = await screen.findByRole("button", { name: "配置 总负责人 的档案权限（未开启）" });
  const grant = () => screen.getByRole("checkbox", { name: "NoEnding 档案权限" });
  const save = () => screen.getByRole("button", { name: "保存权限" });
  fireEvent.click(open);
  expect(screen.getByRole("dialog", { name: "权限配置" }).textContent).toContain("总负责人");
  expect(grant()).toHaveProperty("checked", false);
  expect(save()).toHaveProperty("disabled", true);
  fireEvent.click(grant());
  expect(screen.getByText(/直接修改数据库/)).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: "取消" }));
  expect(api.changeTeam).not.toHaveBeenCalled();
  fireEvent.click(open);
  expect(grant()).toHaveProperty("checked", false);
  fireEvent.click(grant());
  fireEvent.click(save());
  await screen.findByRole("button", { name: "配置 总负责人 的档案权限（已开启）" });
  expect(api.changeTeam).toHaveBeenCalledWith({ id: team.id, revision: "r1" }, {
    action: "set_position_permissions", position_id: seat.id, file_permissions: { vault: true },
  });
  fireEvent.click(screen.getByRole("button", { name: "任命智能体到 总负责人" }));
  expect(screen.getByText(/NoEnding 档案权限已开启/)).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: "取消" }));
  fireEvent.click(screen.getByRole("button", { name: "编辑职位 总负责人" }));
  fireEvent.click(screen.getByRole("button", { name: "档案权限 · 已开启" }));
  expect(grant()).toHaveProperty("checked", true);
  fireEvent.click(grant());
  expect(screen.getByText(/关闭此项不影响其他授权/)).toBeTruthy();
  expect(screen.getByText(/关闭权限被收回的终端/)).toBeTruthy();
  fireEvent.click(save());
  await screen.findByText(/团队已变化/);
  expect(api.changeTeam).toHaveBeenLastCalledWith({ id: team.id, revision: "r2" }, {
    action: "set_position_permissions", position_id: seat.id, file_permissions: { vault: false },
  });
  expect(grant()).toHaveProperty("checked", false);
  fireEvent.click(screen.getByRole("button", { name: "取消" }));
  expect(screen.getByRole("button", { name: "配置 总负责人 的档案权限（已开启）" })).toBeTruthy();
});

it("edits fixed duties directly without changing assignment, title or archive permission", async () => {
  const seat = position("project", "project_lead", "档案管理", { target_id: "p1", file_permissions: { vault: true } });
  const team: Team = { id: "team", revision: "r1", name: "工作区", description: "", guidelines: "", member_ids: [], positions: [seat] };
  vi.mocked(api.getTeam).mockResolvedValue(team);
  vi.mocked(api.changeTeam).mockResolvedValue({ ...team, revision: "r2" });
  render(<TeamDetailView teamId={team.id} navigate={vi.fn()} />);
  fireEvent.click(await screen.findByRole("button", { name: "项目负责人" }));
  const edit = await screen.findByRole("button", { name: "编辑职位 档案管理" });
  fireEvent.click(edit);
  const form = within(screen.getByRole("dialog", { name: "编辑职位" }));
  const title = form.getByRole("textbox", { name: "职位名称" });
  expect(title).toHaveProperty("readOnly", true);
  expect(title).toHaveProperty("value", seat.name);
  expect(form.getByRole("button", { name: "保存职位" })).toHaveProperty("disabled", true);
  expect(form.getByRole("button", { name: "档案权限 · 已开启" })).toHaveProperty("disabled", false);
  expect(form.queryByRole("button", { name: /模板/ })).toBeNull();
  fireEvent.change(form.getByRole("textbox", { name: "简介（可选）" }), { target: { value: "核对证据" } });
  fireEvent.change(form.getByRole("textbox", { name: "职位提示词（可选）" }), { target: { value: "检查交付记录" } });
  expect(api.changeTeam).not.toHaveBeenCalled();
  expect(screen.getByRole("button", { name: "档案权限 · 已开启" })).toHaveProperty("disabled", true);
  fireEvent.click(screen.getByRole("button", { name: "保存职位" }));
  await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  expect(api.changeTeam).toHaveBeenCalledWith({ id: team.id, revision: "r1" }, {
    action: "update_position", position_id: seat.id, input: { name: seat.name, description: "核对证据", prompt: "检查交付记录" },
  });
  expect(api.changeTeam).toHaveBeenCalledTimes(1);
});

it("revokes a task lead grant in task details and refreshes the same team's position and revision", async () => {
  const seat = position("task", "task_lead", "发布验收", { target_id: "w1", members: ["one"], file_permissions: { vault: true } });
  const team: Team = { id: "team", revision: "r1", name: "工作区", description: "", guidelines: "", member_ids: ["one"], positions: [seat] };
  vi.mocked(api.getTeam).mockResolvedValue(team);
  vi.mocked(api.listTeams).mockResolvedValue({ teams: [team], unreadable_teams: [] });
  vi.mocked(api.listTeamAgents).mockResolvedValue([{ id: "one", name: "小诺", project_id: "p1", archived: false }]);
  vi.mocked(api.changeTeam).mockResolvedValueOnce({
    ...team, revision: "r2", positions: [{ ...seat, file_permissions: { vault: false } }],
  }).mockResolvedValueOnce({ ...team, revision: "r3" });
  render(<>
    <TeamDetailView teamId={team.id} navigate={vi.fn()} />
    <TargetAppointmentSection kind="task_lead" targetId="w1" navigate={vi.fn()} />
  </>);
  const task = within(await screen.findByRole("region", { name: "任务负责人席位" }));
  fireEvent.click(await screen.findByRole("button", { name: "任务负责人", expanded: false }));
  const overview = within(await screen.findByRole("region", { name: "任务负责人列表" }));
  fireEvent.click(task.getByRole("button", { name: "配置 发布验收 的档案权限（已开启）" }));
  fireEvent.click(screen.getByRole("checkbox", { name: "NoEnding 档案权限" }));
  fireEvent.click(screen.getByRole("button", { name: "保存权限" }));
  const off = { name: "配置 发布验收 的档案权限（未开启）" };
  expect(await overview.findByRole("button", off)).toBeTruthy();
  expect(task.getByRole("button", off)).toBeTruthy();
  expect(overview.getByText("小诺")).toBeTruthy();
  fireEvent.click(overview.getByRole("button", off));
  fireEvent.click(screen.getByRole("checkbox", { name: "NoEnding 档案权限" }));
  fireEvent.click(screen.getByRole("button", { name: "保存权限" }));
  expect(await task.findByRole("button", { name: "配置 发布验收 的档案权限（已开启）" })).toBeTruthy();
  expect(api.changeTeam).toHaveBeenLastCalledWith({ id: team.id, revision: "r2" }, {
    action: "set_position_permissions", position_id: seat.id, file_permissions: { vault: true },
  });
});

it("requires explicit release of every conflicting seat when transferring a member", async () => {
  const lead = { id: "lead", name: "小诺", project_id: "profile-1", archived: false };
  const other = { id: "other", name: "小安", project_id: "profile-2", archived: false };
  const team: Team = {
    id: "team", revision: "r1", name: "发布组", description: "", guidelines: "", member_ids: [lead.id], positions: [
      position("chief", "chief", "总负责人"),
      position("p1-lead", "project_lead", "项目一", { target_id: "p1", members: [lead.id] }),
      position("p2-lead", "project_lead", "项目二", { target_id: "p2", members: [lead.id] }),
      position("t1-lead", "task_lead", "验收", { target_id: "t1" }),
    ],
  };
  vi.mocked(api.listTeams).mockResolvedValue({ teams: [team], unreadable_teams: [] });
  vi.mocked(api.listTeamAgents).mockResolvedValue([lead, other]);
  vi.mocked(api.changeTeam).mockImplementation(async (_version, edit) => {
    if (edit.action !== "transfer") throw new Error("预期调任");
    return { ...team, revision: "r2", positions: team.positions.map(seat => ({ ...seat,
      members: seat.id === edit.to_position_id ? [edit.agent_id] : edit.from_position_ids.includes(seat.id) ? [] : seat.members,
    })) };
  });
  render(<Workspace initialRoute={{ view: "team-roles" }} />);
  const chief = within(await screen.findByRole("region", { name: "总负责人" }));
  fireEvent.click(chief.getByRole("button", { name: "任命智能体到 总负责人" }));
  const appoint = within(screen.getByRole("dialog", { name: "任命智能体" }));
  expect(await appoint.findByRole("radio", { name: lead.name })).toHaveProperty("disabled", true);
  fireEvent.click(appoint.getByRole("radio", { name: other.name }));
  expect(appoint.getByRole("status").textContent).toContain("自动加入团队");
  expect(appoint.getByText(/互斥职位.*项目一.*项目二/)).toBeTruthy();
  fireEvent.click(appoint.getByRole("button", { name: "取消" }));

  const members = within(screen.getByRole("region", { name: "团队成员" }));
  fireEvent.click(await members.findByRole("button", { name: `安排 ${lead.name} 的分工` }));
  const transfer = within(screen.getByRole("dialog", { name: "安排分工" }));
  expect(transfer.queryByRole("radio", { name: /项目一/ })).toBeNull();
  fireEvent.click(transfer.getByRole("radio", { name: "任务负责人 · 验收" }));
  expect(transfer.getByRole("button", { name: "确认任命" })).toHaveProperty("disabled", false);
  fireEvent.click(transfer.getByRole("radio", { name: "总负责人" }));
  const p1 = transfer.getByRole("checkbox", { name: /项目一/ });
  const p2 = transfer.getByRole("checkbox", { name: /项目二/ });
  expect(p1).toHaveProperty("checked", false);
  expect(p2).toHaveProperty("checked", false);
  fireEvent.click(p1);
  const confirm = transfer.getByRole("button", { name: "确认调任" });
  expect(confirm).toHaveProperty("disabled", true);
  expect(api.changeTeam).not.toHaveBeenCalled();
  fireEvent.click(p2);
  fireEvent.click(confirm);
  await chief.findByText(lead.name);
  expect(api.changeTeam).toHaveBeenCalledWith({ id: "team", revision: "r1" }, {
    action: "transfer", agent_id: lead.id, from_position_ids: ["p1-lead", "p2-lead"], to_position_id: "chief",
  });
  fireEvent.click(screen.getByRole("button", { name: "项目负责人" }));
  expect(within(screen.getByRole("region", { name: "项目负责人列表" })).getAllByText("空缺")).toHaveLength(2);
});

it("shows the removed-team feedback for a legacy team route", async () => {
  const teamId = "d87e5635-f56c-437d-b1aa-b6a67db96be1";
  vi.mocked(api.getTeam).mockResolvedValue(null);
  render(<Workspace initialRoute={{ view: "team", teamId, initialTitle: "旧团队" }} />);
  expect(await screen.findByText("此团队已移除。")).toBeTruthy();
  expect(screen.getByRole("heading", { name: "旧团队" })).toBeTruthy();
  expect(screen.queryByRole("button", { name: "编辑团队" })).toBeNull();
  expect(api.getTeam).toHaveBeenCalledWith(teamId);
});

it("counts distinct members in the card title and opens their agent project", async () => {
  const navigate = vi.fn();
  vi.mocked(api.getTeam).mockResolvedValue({
    id: "team", revision: "r1", name: "发布组", description: "", guidelines: "",
    member_ids: ["reviewer", "former"],
    positions: [
      position("review", "project_lead", "验收", { target_id: "p1", members: ["reviewer"] }),
      position("record", "task_lead", "记录", { target_id: "w1", members: ["reviewer"] }),
      position("legacy", "task_lead", "历史交接", { target_id: "w2", members: ["former"] }),
    ],
  });
  vi.mocked(api.listTeamAgents).mockResolvedValue([
    { id: "reviewer", project_id: "review-project", name: "测试员", archived: false },
    { id: "former", project_id: "archived-project", name: "旧成员", archived: true },
    { id: "other-archived", project_id: "unassigned-project", name: "归档候选人", archived: true },
  ]);
  render(<TeamDetailView teamId="team" navigate={navigate} />);

  expect(await screen.findByRole("heading", { name: "成员（2）" })).toBeTruthy();
  const members = within(screen.getByRole("region", { name: "团队成员" }));
  fireEvent.click(await members.findByRole("button", { name: "测试员 项目负责人 · 验收、任务负责人 · 记录" }));
  expect(navigate).toHaveBeenLastCalledWith({
    view: "project", projectId: "review-project", initialTitle: "测试员", entry: "agent", fromAgents: true,
  });
  fireEvent.click(members.getByRole("button", { name: "旧成员 任务负责人 · 历史交接" }));
  expect(navigate).toHaveBeenLastCalledWith({
    view: "project", projectId: "archived-project", initialTitle: "旧成员", entry: "agent", fromAgents: true,
  });
  expect(members.getByRole("button", { name: "安排 测试员 的分工" })).toBeTruthy();
  expect(members.queryByRole("button", { name: "安排 旧成员 的分工" })).toBeNull();
});

it("refreshes the roster after a failed load and filters large assignment lists by holder or target", async () => {
  vi.mocked(api.listTeams).mockResolvedValue({ teams: [{
    id: "team", revision: "r1", name: "发布组", description: "", guidelines: "", member_ids: ["ned"],
    positions: Array.from({ length: 10 }, (_, i) => position(`task${i}`, "task_lead", `验收${i}`, {
      target_id: `w${i}`, members: i === 3 ? ["ned"] : [],
    })),
  }], unreadable_teams: [] });
  vi.mocked(api.listTeamAgents).mockRejectedValueOnce(new Error("暂时离线"))
    .mockResolvedValue([{ id: "ned", project_id: "p1", name: "Ned", specialty: "工程交付", archived: false }]);
  render(<Workspace initialRoute={{ view: "team-roles" }} />);
  await screen.findByText(/暂时离线/);
  fireEvent.click(screen.getByRole("button", { name: "刷新团队" }));
  await screen.findByText("工程交付");
  expect(screen.queryByText(/暂时离线/)).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "任务负责人" }));
  const search = screen.getByRole("textbox", { name: "搜索任务负责人" });
  const tasks = within(screen.getByRole("region", { name: "任务负责人列表" }));
  fireEvent.change(search, { target: { value: "ned" } });
  expect(tasks.getByRole("button", { name: "打开任务 验收3" })).toBeTruthy();
  expect(tasks.queryByRole("button", { name: "打开任务 验收9" })).toBeNull();
  fireEvent.change(search, { target: { value: "验收9" } });
  expect(tasks.getByRole("button", { name: "任命智能体到 验收9" })).toBeTruthy();
  expect(tasks.queryByRole("button", { name: "打开任务 验收3" })).toBeNull();
});

it("finds agent templates by professional specialty without counting it as a document", async () => {
  vi.mocked(api.listAgentTemplates).mockResolvedValue({ templates: [
    { id: "a", name: "验收模板", revision: "1", documents: {
      agents: null, soul: "细致", user: null, heartbeat: null, intro: null, specialty: "质量验证",
    } },
  ], unreadable_templates: [] });
  render(<Workspace initialRoute={{ view: "team-roles", tab: "agent-templates" }} />);
  await screen.findByText("质量验证");
  const search = screen.getByRole("textbox", { name: "搜索智能体模板" });
  fireEvent.change(search, { target: { value: "架构" } });
  expect(screen.getByText("没有匹配的智能体模板")).toBeTruthy();
  fireEvent.change(search, { target: { value: "质量" } });
  expect(screen.getByText("验收模板")).toBeTruthy();
  expect(screen.getByText("1 份文档")).toBeTruthy();
});
