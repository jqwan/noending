import { useEffect, useState } from "react";
import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeAll, beforeEach, expect, it, vi } from "vitest";
import { api } from "../../api";
import { EVT_REMOVED, removedTargets, type RemovedTargets } from "../../app/removedTargets";
import Router, { prepareRouteModule } from "../../app/Router";
import type { Route } from "../../app/routes";
import { clearReadResources } from "../../hooks/readResource";
import { viewState } from "../../hooks/useViewState";
import type { RoleTemplate, RoleTemplateApplications, ScheduleTemplate, Team, TeamPosition } from "../../types";
import TeamDetailView from "./TeamDetailView";
import TargetAppointmentSection from "./TargetAppointmentSection";

vi.mock("../../api", () => ({ api: {
  listRoleTemplates: vi.fn(), getRoleTemplate: vi.fn(), saveRoleTemplate: vi.fn(), deleteRoleTemplate: vi.fn(),
  roleTemplateApplications: vi.fn(), applyRoleTemplate: vi.fn(),
  listTeams: vi.fn(), getTeam: vi.fn(), changeTeam: vi.fn(),
  listTeamAgents: vi.fn(),
  listScheduleTemplates: vi.fn(), saveScheduleTemplate: vi.fn(), deleteScheduleTemplate: vi.fn(),
  listAgentTemplates: vi.fn(), saveAgentTemplate: vi.fn(), deleteAgentTemplate: vi.fn(),
} }));

const template: RoleTemplate = {
  id: "template", revision: "template-v1", template_name: "通用审阅", name: "审阅者", description: "核对证据", prompt: "检查交付记录",
};

function position(id: string, kind: TeamPosition["kind"], name: string, fields: Partial<TeamPosition> = {}): TeamPosition {
  return { id, kind, name, target_id: null, members: [], revision: "v1",
    template: null, customized: false, description: "", prompt: "", ...fields };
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
  removedTargets.roleTemplates.clear();
  removedTargets.scheduleTemplates.clear();
  removedTargets.agentTemplates.clear();
  vi.mocked(api.listTeams).mockResolvedValue({ teams: [], unreadable_teams: [] });
  vi.mocked(api.listRoleTemplates).mockResolvedValue({ templates: [], unreadable_templates: [] });
  vi.mocked(api.listTeamAgents).mockResolvedValue([]);
});
afterEach(cleanup);

it("creates and deletes an instruction template from the team board's third tab", async () => {
  vi.mocked(api.listTeams).mockResolvedValue({ teams: [{
    id: "team", revision: "1", name: "发布组", description: "", guidelines: "", positions: [],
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
  const instructions = screen.getByRole("button", { name: "指令模板", pressed: false });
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
  const documents = { "AGENTS.md": "按验收清单工作", "SOUL.md": "谨慎核对", "HEARTBEAT.md": "查看到期任务", "USER.md": "先给结论", "名片简介": "我负责验收" };
  for (const [filename, text] of Object.entries(documents)) {
    fireEvent.change(form.getByRole("textbox", { name: filename }), { target: { value: text } });
  }
  fireEvent.click(form.getByRole("button", { name: "保存" }));
  await screen.findByRole("heading", { name: "验收模板" });
  expect(within(screen.getByRole("region", { name: "AGENTS.md" })).getByText("按验收清单工作")).toBeTruthy();

  fireEvent.click(screen.getByRole("button", { name: "编辑智能体模板" }));
  const edit = within(screen.getByRole("dialog", { name: "编辑智能体模板" }));
  expect(edit.getByRole("textbox", { name: "名片简介" })).toHaveProperty("value", "我负责验收");
  fireEvent.change(edit.getByRole("textbox", { name: "名片简介" }), { target: { value: "我验收发布交付" } });
  fireEvent.click(edit.getByRole("button", { name: "保存" }));
  await screen.findByText("我验收发布交付");
  fireEvent.click(screen.getByRole("button", { name: "删除智能体模板" }));
  fireEvent.click(screen.getByRole("button", { name: "确认删除模板" }));
  await screen.findByText("还没有智能体模板。");
  expect(api.deleteAgentTemplate).toHaveBeenCalledWith({ id: "review", revision: "v2" });
});

it("opens a named template from its subboard, edits details and previews team applications", async () => {
  let current: RoleTemplate | null = null;
  vi.mocked(api.listRoleTemplates).mockImplementation(async () => ({ templates: current ? [current] : [], unreadable_templates: [] }));
  vi.mocked(api.getRoleTemplate).mockImplementation(async () => current);
  vi.mocked(api.saveRoleTemplate).mockImplementation(async (input, version) => {
    current = { ...input.content, template_name: input.template_name, id: "template", revision: version ? "t-rev2" : "t-rev1" };
    return current;
  });
  vi.mocked(api.deleteRoleTemplate).mockImplementation(async () => { current = null; });
  vi.mocked(api.applyRoleTemplate).mockResolvedValue({ write_failures: [] });
  vi.mocked(api.roleTemplateApplications).mockImplementation(async (): Promise<RoleTemplateApplications> => ({
    team_applications: [{
      team_id: "release", team_name: "发布组",
      role: { ...template, name: "本地职位名", id: "role-a", revision: "role-rev1", prompt: "旧版", template: current, customized: false },
    }, {
      team_id: "review", team_name: "审阅组",
      role: { ...template, name: "专用职位", id: "role-b", revision: "role-rev4", prompt: "自定义", template: current, customized: true },
    }],
    unreadable_teams: [],
  }));

  render(<Workspace initialRoute={{ view: "team-roles" }} />);
  await screen.findByText("当前团队不可用。");
  const heading = screen.getByRole("heading", { name: "团队与模板" });
  fireEvent.click(screen.getByRole("button", { name: "职位模板" }));
  expect(screen.getByRole("heading", { name: "团队与模板" })).toBe(heading);
  await screen.findByText("还没有职位模板。");
  fireEvent.click(screen.getByRole("button", { name: "新建职位模板" }));
  fireEvent.change(screen.getByRole("textbox", { name: "模板名称" }), { target: { value: "发布 · 通用" } });
  fireEvent.change(screen.getByRole("textbox", { name: "默认职位名称" }), { target: { value: "审阅者" } });
  fireEvent.click(screen.getByRole("button", { name: "保存模板" }));
  await screen.findByRole("heading", { name: "发布 · 通用" });
  fireEvent.click(screen.getByRole("button", { name: "编辑模板" }));
  fireEvent.change(screen.getByRole("textbox", { name: "职位提示词（可选）" }), { target: { value: "验收证据" } });
  fireEvent.click(screen.getByRole("button", { name: "保存模板" }));
  await screen.findByText("验收证据");
  const apply = screen.getByRole("button", { name: "批量应用模板" });
  await waitFor(() => expect(apply).toHaveProperty("disabled", false));
  fireEvent.click(apply);
  expect(await screen.findByRole("checkbox", { name: "发布组 · 本地职位名", checked: true })).toBeTruthy();
  expect(screen.getByRole("checkbox", { name: "审阅组 · 专用职位", checked: false })).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: "应用到 1 个职位" }));
  expect(api.applyRoleTemplate).toHaveBeenCalledWith({ id: "template", revision: "t-rev2" }, [
    { team_id: "release", id: "role-a", revision: "role-rev1" },
  ]);
  await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  fireEvent.click(screen.getByRole("button", { name: "删除模板" }));
  fireEvent.click(screen.getByRole("button", { name: "确认删除模板" }));
  await screen.findByText("还没有职位模板。");
  expect(screen.getByRole("button", { name: "职位模板", pressed: true })).toBeTruthy();
});

it("previews a team position separately from editing and assignment, and opens its source template", async () => {
  let team: Team = { id: "team", revision: "r0", name: "发布组", description: "", guidelines: "", positions: [] };
  let revision = 0;
  vi.mocked(api.listRoleTemplates).mockResolvedValue({ templates: [template], unreadable_templates: [] });
  vi.mocked(api.getRoleTemplate).mockResolvedValue(template);
  vi.mocked(api.roleTemplateApplications).mockResolvedValue({ team_applications: [], unreadable_teams: [] });
  vi.mocked(api.listTeamAgents).mockResolvedValue([{ id: "reviewer", name: "小诺", project_id: "review-project", archived: false }]);
  vi.mocked(api.listTeams).mockImplementation(async () => ({ teams: [team], unreadable_teams: [] }));
  vi.mocked(api.changeTeam).mockImplementation(async (version, edit) => {
    if (team.revision !== version.revision) throw new Error("团队已变化");
    const positions = [...team.positions];
    if (edit.action === "create_position") positions.push({
      ...edit.input, id: `position-${revision}`, kind: edit.kind, target_id: null, members: [],
      revision: "p0", template: edit.template ? template : null, customized: false,
    });
    if (edit.action === "appoint" || edit.action === "dismiss") {
      const index = positions.findIndex(position => position.id === edit.position_id);
      positions[index] = { ...positions[index], members: edit.action === "appoint" ? [edit.agent_id] : [] };
    }
    team = { ...team, ...(edit.action === "update" && edit.input), revision: `r${++revision}`, positions };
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

  fireEvent.click(screen.getByRole("button", { name: "从模板添加专项组职位" }));
  const search = await screen.findByRole("textbox", { name: "搜索职位模板" });
  fireEvent.change(search, { target: { value: "不存在的职位" } });
  expect(screen.getByText("没有匹配的职位模板。")).toBeTruthy();
  fireEvent.change(search, { target: { value: "审阅者" } });
  fireEvent.click(await screen.findByRole("button", { name: "选择模板 通用审阅" }));
  expect(screen.getByRole("textbox", { name: "职位名称" })).toHaveProperty("value", "审阅者");
  fireEvent.change(screen.getByRole("textbox", { name: "职位名称" }), { target: { value: "发布验收" } });
  fireEvent.click(screen.getByRole("button", { name: "保存职位" }));
  const positions = await screen.findByRole("region", { name: "专项组列表" });
  expect(within(positions).getByText("空缺")).toBeTruthy();
  const preview = within(positions).getByRole("button", { name: "发布验收", expanded: false });
  expect(within(positions).queryByRole("region", { name: "发布验收职位内容" })).toBeNull();
  fireEvent.click(preview);
  const content = within(positions).getByRole("region", { name: "发布验收职位内容" });
  expect(within(content).getByText("检查交付记录")).toBeTruthy();
  fireEvent.click(within(positions).getByRole("button", { name: "编辑职位 发布验收" }));
  const editor = screen.getByRole("dialog", { name: "编辑职位" });
  fireEvent.click(within(editor).getByRole("button", { name: "取消" }));
  expect(within(positions).getByRole("button", { name: "发布验收", expanded: true })).toBe(preview);
  const fill = within(positions).getByRole("button", { name: "任命智能体到 发布验收" });
  fireEvent.click(fill);
  fireEvent.click(await screen.findByRole("radio", { name: "小诺" }));
  fireEvent.change(screen.getByRole("textbox", { name: "搜索智能体" }), { target: { value: "其他成员" } });
  expect(screen.getByText("没有匹配的智能体。")).toBeTruthy();
  expect(screen.getByText("就任后的职位权限")).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: "确认任命" }));
  expect(await within(positions).findByText("小诺")).toBeTruthy();
  expect(within(await screen.findByRole("region", { name: "团队成员" })).getByText("发布验收")).toBeTruthy();
  await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  expect(within(positions).queryByRole("button", { name: "任命智能体到 发布验收" })).toBeNull();
  fireEvent.click(within(positions).getByRole("button", { name: "罢免 发布验收 的现任智能体" }));
  fireEvent.click(screen.getByRole("button", { name: "确认罢免" }));
  expect(await within(positions).findByText("空缺")).toBeTruthy();

  fireEvent.click(screen.getByRole("button", { name: "新建专项组职位" }));
  fireEvent.change(screen.getByRole("textbox", { name: "职位名称" }), { target: { value: "交接记录" } });
  fireEvent.click(screen.getByRole("button", { name: "保存职位" }));
  expect(await within(positions).findByText("交接记录")).toBeTruthy();
  expect(within(positions).queryByRole("button", { name: "交接记录" })).toBeNull();
  expect(team.positions[1].template).toBeNull();
  fireEvent.click(preview);
  expect(within(positions).queryByRole("region", { name: "发布验收职位内容" })).toBeNull();
  fireEvent.click(preview);
  fireEvent.click(within(content).getByRole("button", { name: "模板 · 通用审阅" }));
  expect(await screen.findByRole("heading", { name: "通用审阅" })).toBeTruthy();
});

it("creates a reusable template from the current position draft without saving the position", async () => {
  const team: Team = {
    id: "team", revision: "r1", name: "发布组", description: "", guidelines: "",
    positions: [{ ...template, id: "review", template, customized: true, kind: "specialist", target_id: null, members: ["agent"] }],
  };
  let templates = [template];
  vi.mocked(api.getTeam).mockResolvedValue(team);
  vi.mocked(api.listRoleTemplates).mockImplementation(async () => ({ templates, unreadable_templates: [] }));
  vi.mocked(api.saveRoleTemplate).mockRejectedValueOnce(new Error("模板目录不可写"))
    .mockImplementation(async input => {
      const saved = { ...input.content, template_name: input.template_name, id: "new-template", revision: "v1" };
      templates = [...templates, saved];
      return saved;
    });

  render(<TeamDetailView teamId={team.id} navigate={vi.fn()} />);
  fireEvent.click(await screen.findByRole("button", { name: "编辑职位 审阅者" }));
  const editor = within(screen.getByRole("dialog", { name: "编辑职位" }));
  const draft = { name: "发布负责人", description: "统筹交付", prompt: "先检查关键回归" };
  const positionName = editor.getByRole("textbox", { name: "职位名称" });
  fireEvent.change(positionName, { target: { value: draft.name } });
  fireEvent.change(editor.getByRole("textbox", { name: "简介（可选）" }), { target: { value: draft.description } });
  const positionPrompt = editor.getByRole("textbox", { name: "职位提示词（可选）" });
  fireEvent.change(positionPrompt, { target: { value: draft.prompt } });

  const addTemplate = editor.getByRole("button", { name: "添加为职位模板" });
  addTemplate.focus();
  fireEvent.click(addTemplate);
  const templateDialog = () => within(screen.getByRole("dialog", { name: "添加为职位模板" }));
  expect(document.activeElement).toBe(templateDialog().getByRole("textbox", { name: "模板名称" }));
  fireEvent.keyDown(document, { key: "Escape" });
  expect(screen.queryByRole("dialog", { name: "添加为职位模板" })).toBeNull();
  expect(document.activeElement).toBe(addTemplate);
  expect(positionPrompt).toHaveProperty("value", draft.prompt);
  expect(api.saveRoleTemplate).not.toHaveBeenCalled();

  fireEvent.click(addTemplate);
  const templateName = templateDialog().getByRole("textbox", { name: "模板名称" });
  expect(templateName).toHaveProperty("value", draft.name);
  expect(templateDialog().getByRole("textbox", { name: "默认职位名称" })).toHaveProperty("value", draft.name);
  expect(templateDialog().getByRole("textbox", { name: "简介（可选）" })).toHaveProperty("value", draft.description);
  expect(templateDialog().getByRole("textbox", { name: "职位提示词（可选）" })).toHaveProperty("value", draft.prompt);
  fireEvent.change(templateName, { target: { value: "发布 · 通用" } });
  const saveTemplate = templateDialog().getByRole("button", { name: "保存模板" });
  fireEvent.click(saveTemplate);
  await templateDialog().findByText(/模板目录不可写/);
  expect(templateName).toHaveProperty("value", "发布 · 通用");
  fireEvent.click(saveTemplate);
  await waitFor(() => expect(screen.queryByRole("dialog", { name: "添加为职位模板" })).toBeNull());
  expect(api.saveRoleTemplate).toHaveBeenLastCalledWith({ template_name: "发布 · 通用", content: draft });
  expect(api.changeTeam).not.toHaveBeenCalled();
  expect(positionName).toHaveProperty("value", draft.name);
  expect(positionPrompt).toHaveProperty("value", draft.prompt);

  fireEvent.click(editor.getByRole("button", { name: "取消" }));
  expect(screen.getByRole("button", { name: "编辑职位 审阅者" })).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: "从模板添加专项组职位" }));
  fireEvent.click(await screen.findByRole("button", { name: "选择模板 发布 · 通用" }));
  const newPosition = within(screen.getByRole("dialog", { name: "新建专项组职位" }));
  expect(newPosition.getByRole("textbox", { name: "职位名称" })).toHaveProperty("value", draft.name);
  expect(newPosition.getByRole("textbox", { name: "职位提示词（可选）" })).toHaveProperty("value", draft.prompt);
  expect(newPosition.queryByRole("button", { name: "添加为职位模板" })).toBeNull();
});

it("opens the singleton team with every type of position and links each lead to its target", async () => {
  const navigate = vi.fn();
  const { default: TeamsRolesView } = await import("./TeamsRolesView");
  vi.mocked(api.listTeams).mockResolvedValue({ teams: [{
    id: "team", revision: "r1", name: "发布组", description: "", guidelines: "交付前核对",
    positions: [
      position("chief", "chief", "总负责人", { prompt: "协调跨项目工作" }),
      position("office", "office", "项目登记"),
      position("specialist", "specialist", "评审"),
      position("project", "project_lead", "NoEnding", { target_id: "p1" }),
      position("task", "task_lead", "文档", { target_id: "w1" }),
    ],
  }], unreadable_teams: [] });

  render(<TeamsRolesView navigate={navigate} />);
  await screen.findByRole("heading", { name: "发布组" });
  for (const title of ["总负责人", "总务处", "专项组", "项目负责人", "任务负责人"]) {
    expect(screen.getByRole("heading", { name: title })).toBeTruthy();
  }
  for (const name of ["总负责人", "项目登记", "评审", "NoEnding", "文档"]) {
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
  expect(permissions.getByText(/可以任免总务处、专项组/)).toBeTruthy();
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
  const seat = position("special", "specialist", "档案管理员");
  const team: Team = { id: "team", revision: "r1", name: "工作区", description: "", guidelines: "", positions: [seat] };
  vi.mocked(api.getTeam).mockResolvedValue(team);
  vi.mocked(api.changeTeam).mockResolvedValueOnce({
    ...team, revision: "r2", positions: [{ ...seat, file_permissions: { vault: true } }],
  }).mockRejectedValueOnce(new Error("团队已变化"));
  render(<TeamDetailView teamId={team.id} navigate={vi.fn()} />);
  const open = await screen.findByRole("button", { name: "配置 档案管理员 的档案权限（未开启）" });
  const grant = () => screen.getByRole("checkbox", { name: "NoEnding 档案权限" });
  const save = () => screen.getByRole("button", { name: "保存权限" });
  fireEvent.click(open);
  expect(screen.getByRole("dialog", { name: "权限配置" }).textContent).toContain("专项组职位 · 档案管理员");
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
  await screen.findByRole("button", { name: "配置 档案管理员 的档案权限（已开启）" });
  expect(api.changeTeam).toHaveBeenCalledWith({ id: team.id, revision: "r1" }, {
    action: "set_position_permissions", position_id: seat.id, file_permissions: { vault: true },
  });
  fireEvent.click(screen.getByRole("button", { name: "任命智能体到 档案管理员" }));
  expect(screen.getByText(/NoEnding 档案权限已开启/)).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: "取消" }));
  fireEvent.click(screen.getByRole("button", { name: "编辑职位 档案管理员" }));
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
  expect(screen.getByRole("button", { name: "配置 档案管理员 的档案权限（已开启）" })).toBeTruthy();
});

it("keeps permission edits independent from position drafts and template restoration", async () => {
  const seat = position("office", "office", "档案管理", { template, customized: true, file_permissions: { vault: true } });
  const team: Team = { id: "team", revision: "r1", name: "工作区", description: "", guidelines: "", positions: [seat] };
  vi.mocked(api.getTeam).mockResolvedValue(team);
  vi.mocked(api.changeTeam).mockResolvedValue({ ...team, revision: "r2" });
  render(<TeamDetailView teamId={team.id} navigate={vi.fn()} />);
  const edit = await screen.findByRole("button", { name: "编辑职位 档案管理" });
  fireEvent.click(edit);
  fireEvent.change(screen.getByRole("textbox", { name: "职位名称" }), { target: { value: "资料管理" } });
  expect(screen.getByRole("button", { name: "档案权限 · 已开启" })).toHaveProperty("disabled", true);
  fireEvent.click(screen.getByRole("button", { name: "保存职位" }));
  await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  expect(api.changeTeam).toHaveBeenCalledWith({ id: team.id, revision: "r1" }, {
    action: "update_position", position_id: seat.id, input: { name: "资料管理", description: "", prompt: "" },
  });
  fireEvent.click(edit);
  fireEvent.click(screen.getByRole("button", { name: "从模板恢复" }));
  fireEvent.click(screen.getByRole("button", { name: "确认恢复" }));
  await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  expect(api.changeTeam).toHaveBeenCalledTimes(2);
  expect(api.changeTeam).toHaveBeenLastCalledWith({ id: team.id, revision: "r2" }, {
    action: "restore_position", position_id: seat.id, template: { id: template.id, revision: template.revision },
  });
});

it("revokes a task lead grant in task details and refreshes the same team's position and revision", async () => {
  const seat = position("task", "task_lead", "发布验收", { target_id: "w1", members: ["one"], file_permissions: { vault: true } });
  const team: Team = { id: "team", revision: "r1", name: "工作区", description: "", guidelines: "", positions: [seat] };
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
  const officeMember = { id: "office", name: "小安", project_id: "profile-2", archived: false };
  let team: Team = {
    id: "team", revision: "r1", name: "发布组", description: "", guidelines: "", positions: [
      position("office-1", "office", "统筹"),
      position("office-2", "office", "在任席位", { members: [officeMember.id] }),
      position("p1-lead", "project_lead", "项目一", { target_id: "p1", members: [lead.id] }),
      position("p2-lead", "project_lead", "项目二", { target_id: "p2", members: [lead.id] }),
      position("specialist-1", "specialist", "验收", { members: [lead.id] }),
    ],
  };
  vi.mocked(api.listTeams).mockImplementation(async () => ({ teams: [team], unreadable_teams: [] }));
  vi.mocked(api.listTeamAgents).mockResolvedValue([lead, officeMember]);
  vi.mocked(api.changeTeam).mockImplementation(async (_version, edit) => {
    if (edit.action !== "transfer") throw new Error("预期调任");
    team = { ...team, revision: "r2", positions: team.positions.map(seat => ({ ...seat,
      members: seat.id === edit.to_position_id ? [edit.agent_id] : edit.from_position_ids.includes(seat.id) ? [] : seat.members,
    })) };
    return team;
  });
  render(<Workspace initialRoute={{ view: "team-roles" }} />);
  const office = within(await screen.findByRole("region", { name: "总务处列表" }));
  fireEvent.click(office.getByRole("button", { name: "任命智能体到 统筹" }));
  const appoint = within(screen.getByRole("dialog", { name: "任命智能体" }));
  expect(await appoint.findByRole("radio", { name: lead.name })).toHaveProperty("disabled", true);
  expect(appoint.getByRole("radio", { name: officeMember.name })).toHaveProperty("disabled", false);
  expect(appoint.getByText(/互斥职位.*项目一.*项目二/)).toBeTruthy();
  fireEvent.click(appoint.getByRole("button", { name: "取消" }));

  const members = within(screen.getByRole("region", { name: "团队成员" }));
  fireEvent.click(await members.findByRole("button", { name: `调任 ${lead.name}` }));
  const transfer = within(screen.getByRole("dialog", { name: "调任智能体" }));
  expect(transfer.queryByRole("radio", { name: /在任席位/ })).toBeNull();
  fireEvent.click(transfer.getByRole("radio", { name: "总务处职位 · 统筹" }));
  const p1 = transfer.getByRole("checkbox", { name: /项目一/ });
  const p2 = transfer.getByRole("checkbox", { name: /项目二/ });
  expect(p1).toHaveProperty("checked", false);
  expect(p2).toHaveProperty("checked", false);
  const confirm = transfer.getByRole("button", { name: "确认调任" });
  fireEvent.click(p1);
  expect(confirm).toHaveProperty("disabled", true);
  expect(api.changeTeam).not.toHaveBeenCalled();
  fireEvent.click(p2);
  fireEvent.click(confirm);
  await office.findByText(lead.name);
  expect(api.changeTeam).toHaveBeenCalledWith({ id: "team", revision: "r1" }, {
    action: "transfer", agent_id: lead.id, from_position_ids: ["p1-lead", "p2-lead"], to_position_id: "office-1",
  });
  expect(within(screen.getByRole("region", { name: "项目负责人列表" })).getAllByText("空缺")).toHaveLength(2);
  expect(within(screen.getByRole("region", { name: "专项组列表" })).getByText(lead.name)).toBeTruthy();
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
  const position = { ...template, template: null, customized: false, kind: "office" as const, target_id: null };
  vi.mocked(api.getTeam).mockResolvedValue({
    id: "team", revision: "r1", name: "发布组", description: "", guidelines: "",
    positions: [
      { ...position, id: "review", name: "验收", members: ["reviewer"] },
      { ...position, id: "record", name: "记录", members: ["reviewer"] },
      { ...position, id: "legacy", name: "历史交接", members: ["former"] },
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
  fireEvent.click(await members.findByRole("button", { name: "测试员 验收、记录" }));
  expect(navigate).toHaveBeenLastCalledWith({
    view: "project", projectId: "review-project", initialTitle: "测试员", entry: "agent", fromAgents: true,
  });
  fireEvent.click(members.getByRole("button", { name: "旧成员 历史交接" }));
  expect(navigate).toHaveBeenLastCalledWith({
    view: "project", projectId: "archived-project", initialTitle: "旧成员", entry: "agent", fromAgents: true,
  });
  expect(members.getByRole("button", { name: "调任 测试员" })).toBeTruthy();
  expect(members.queryByRole("button", { name: "调任 旧成员" })).toBeNull();
});

it("combines the role template prompt filter with search", async () => {
  vi.mocked(api.listRoleTemplates).mockResolvedValue({ templates: [
    template, { ...template, id: "blank", template_name: "待完善模板", prompt: "  " },
  ], unreadable_templates: [] });
  render(<Workspace initialRoute={{ view: "team-roles", tab: "templates" }} />);
  await screen.findByText("通用审阅");
  fireEvent.click(screen.getByRole("button", { name: /^提示词：/ }));
  fireEvent.click(screen.getByRole("option", { name: "未填写" }));
  expect(screen.queryByText("通用审阅")).toBeNull();
  expect(screen.getByText("待完善模板")).toBeTruthy();
  fireEvent.change(screen.getByRole("textbox", { name: "搜索职位模板" }), { target: { value: "交付记录" } });
  expect(screen.getByText("没有匹配的职位模板")).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: /^提示词：/ }));
  fireEvent.click(screen.getByRole("option", { name: "已填写" }));
  expect(screen.getByText("通用审阅")).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: "清除筛选" }));
  expect(screen.getByText("共 2 项")).toBeTruthy();
});
