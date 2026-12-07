import { useEffect, useState } from "react";
import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeAll, beforeEach, expect, it, vi } from "vitest";
import { api } from "../../api";
import { EVT_REMOVED, removedTargets, type RemovedTargets } from "../../app/removedTargets";
import Router, { prepareRouteModule } from "../../app/Router";
import type { Route } from "../../app/routes";
import { clearReadResources } from "../../hooks/readResource";
import { viewState } from "../../hooks/useViewState";
import type { ProjectCardData, RoleTemplate, RoleTemplateApplications, ScheduleTemplate, Team } from "../../types";
import TeamDetailView from "./TeamDetailView";

vi.mock("../../api", () => ({ api: {
  listRoleTemplates: vi.fn(), getRoleTemplate: vi.fn(), saveRoleTemplate: vi.fn(), deleteRoleTemplate: vi.fn(),
  roleTemplateApplications: vi.fn(), applyRoleTemplate: vi.fn(),
  listTeams: vi.fn(), getTeam: vi.fn(), createTeam: vi.fn(), changeTeam: vi.fn(), deleteTeam: vi.fn(),
  listTeamAgents: vi.fn(), listProjectCards: vi.fn(),
  listScheduleTemplates: vi.fn(), saveScheduleTemplate: vi.fn(), deleteScheduleTemplate: vi.fn(),
  listAgentTemplates: vi.fn(), saveAgentTemplate: vi.fn(), deleteAgentTemplate: vi.fn(),
} }));

const template: RoleTemplate = {
  id: "template", revision: "template-v1", template_name: "通用审阅", name: "审阅者", description: "核对证据", prompt: "检查交付记录",
};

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
  removedTargets.teams.clear();
  removedTargets.roleTemplates.clear();
  removedTargets.scheduleTemplates.clear();
  removedTargets.agentTemplates.clear();
  vi.mocked(api.listTeams).mockResolvedValue({ teams: [], unreadable_teams: [] });
  vi.mocked(api.listRoleTemplates).mockResolvedValue({ templates: [], unreadable_templates: [] });
  vi.mocked(api.listTeamAgents).mockResolvedValue([]);
  vi.mocked(api.listProjectCards).mockResolvedValue([]);
});
afterEach(cleanup);

it("creates and deletes an instruction template from the team board's third tab", async () => {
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
  await screen.findByText("还没有团队。");
  const heading = screen.getByRole("heading", { name: "团队与模板" });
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

it("manages the four archive documents of a template in the agent templates tab", async () => {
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
  const documents = { "SOUL.md": "谨慎核对", "HEARTBEAT.md": "查看到期任务", "USER.md": "先给结论", "INTRO.md": "我负责验收" };
  for (const [filename, text] of Object.entries(documents)) {
    fireEvent.change(form.getByRole("textbox", { name: filename }), { target: { value: text } });
  }
  expect(form.getAllByRole("textbox")).toHaveLength(5);
  fireEvent.click(form.getByRole("button", { name: "保存" }));
  await screen.findByRole("heading", { name: "验收模板" });
  expect(within(screen.getByRole("region", { name: "HEARTBEAT.md" })).getByText("查看到期任务")).toBeTruthy();

  fireEvent.click(screen.getByRole("button", { name: "编辑智能体模板" }));
  const edit = within(screen.getByRole("dialog", { name: "编辑智能体模板" }));
  expect(edit.getByRole("textbox", { name: "INTRO.md" })).toHaveProperty("value", "我负责验收");
  fireEvent.change(edit.getByRole("textbox", { name: "INTRO.md" }), { target: { value: "我验收发布交付" } });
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
  await screen.findByText("还没有团队。");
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
  let team: Team | null = null;
  let revision = 0;
  vi.mocked(api.listRoleTemplates).mockResolvedValue({ templates: [template], unreadable_templates: [] });
  vi.mocked(api.getRoleTemplate).mockResolvedValue(template);
  vi.mocked(api.roleTemplateApplications).mockResolvedValue({ team_applications: [], unreadable_teams: [] });
  vi.mocked(api.listTeamAgents).mockResolvedValue([{ id: "reviewer", name: "小诺", project_id: "review-project", archived: false }]);
  vi.mocked(api.createTeam).mockImplementation(async input => team = { ...input, id: "team", revision: "r0", positions: [], project_ids: [] });
  vi.mocked(api.getTeam).mockImplementation(async () => team);
  vi.mocked(api.changeTeam).mockImplementation(async (version, edit) => {
    if (!team || team.revision !== version.revision) throw new Error("团队已变化");
    const positions = [...team.positions];
    if (edit.action === "create_position") positions.push({
      ...edit.input, id: `position-${revision}`, members: [], revision: "p0", template: edit.template ? template : null, customized: false,
    });
    if (edit.action === "set_members") {
      const index = positions.findIndex(position => position.id === edit.position_id);
      positions[index] = { ...positions[index], members: edit.members };
    }
    team = { ...team, revision: `r${++revision}`, positions };
    return team;
  });

  render(<Workspace initialRoute={{ view: "team-roles" }} />);
  fireEvent.click(await screen.findByRole("button", { name: "新建团队" }));
  fireEvent.change(screen.getByRole("textbox", { name: "团队名称" }), { target: { value: "发布组" } });
  fireEvent.change(screen.getByRole("textbox", { name: "团队目标（可选）" }), { target: { value: "交付前核对变更" } });
  fireEvent.click(screen.getByRole("button", { name: "保存团队" }));
  await screen.findByRole("heading", { name: "发布组" });
  expect(screen.getByRole("heading", { name: "成员（0）" })).toBeTruthy();

  fireEvent.click(screen.getByRole("button", { name: "从模板添加职位" }));
  const search = await screen.findByRole("textbox", { name: "搜索职位模板" });
  fireEvent.change(search, { target: { value: "不存在的职位" } });
  expect(screen.getByText("没有匹配的职位模板。")).toBeTruthy();
  fireEvent.change(search, { target: { value: "审阅者" } });
  fireEvent.click(await screen.findByRole("button", { name: "选择模板 通用审阅" }));
  expect(screen.getByRole("textbox", { name: "职位名称" })).toHaveProperty("value", "审阅者");
  fireEvent.change(screen.getByRole("textbox", { name: "职位名称" }), { target: { value: "发布验收" } });
  fireEvent.click(screen.getByRole("button", { name: "保存职位" }));
  const positions = await screen.findByRole("region", { name: "团队职位列表" });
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
  const fill = within(positions).getByRole("button", { name: "分配智能体到 发布验收" });
  fireEvent.click(fill);
  fireEvent.click(await screen.findByRole("checkbox", { name: "小诺" }));
  fireEvent.change(screen.getByRole("textbox", { name: "搜索智能体" }), { target: { value: "其他成员" } });
  expect(screen.getByText("没有匹配的智能体。")).toBeTruthy();
  expect(screen.getByText("已选 1 位智能体")).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: "保存任命" }));
  expect(await within(positions).findByText("小诺")).toBeTruthy();
  expect(within(await screen.findByRole("region", { name: "团队成员" })).getByText("发布验收")).toBeTruthy();
  await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  fireEvent.click(fill);
  fireEvent.click(screen.getByRole("checkbox", { name: "小诺", checked: true }));
  fireEvent.click(screen.getByRole("button", { name: "保存任命" }));
  expect(await within(positions).findByText("空缺")).toBeTruthy();

  fireEvent.click(screen.getByRole("button", { name: "新建职位" }));
  fireEvent.change(screen.getByRole("textbox", { name: "职位名称" }), { target: { value: "交接记录" } });
  fireEvent.click(screen.getByRole("button", { name: "保存职位" }));
  expect(await within(positions).findByText("交接记录")).toBeTruthy();
  expect(within(positions).queryByRole("button", { name: "交接记录" })).toBeNull();
  expect(team!.positions[1].template).toBeNull();
  fireEvent.click(preview);
  expect(within(positions).queryByRole("region", { name: "发布验收职位内容" })).toBeNull();
  fireEvent.click(preview);
  fireEvent.click(within(content).getByRole("button", { name: "模板 · 通用审阅" }));
  expect(await screen.findByRole("heading", { name: "通用审阅" })).toBeTruthy();
});

it("creates a reusable template from the current position draft without saving the position", async () => {
  const team: Team = {
    id: "team", revision: "r1", name: "发布组", description: "", guidelines: "", project_ids: [],
    positions: [{ ...template, id: "review", template, customized: true, members: ["agent"] }],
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
  fireEvent.click(screen.getByRole("button", { name: "从模板添加职位" }));
  fireEvent.click(await screen.findByRole("button", { name: "选择模板 发布 · 通用" }));
  const newPosition = within(screen.getByRole("dialog", { name: "新建职位" }));
  expect(newPosition.getByRole("textbox", { name: "职位名称" })).toHaveProperty("value", draft.name);
  expect(newPosition.getByRole("textbox", { name: "职位提示词（可选）" })).toHaveProperty("value", draft.prompt);
  expect(newPosition.queryByRole("button", { name: "添加为职位模板" })).toBeNull();
});

it("links several projects from team detail and lets users clear every link", async () => {
  const navigate = vi.fn();
  const team: Team = {
    id: "team", revision: "r1", name: "发布组", description: "", guidelines: "", positions: [], project_ids: [],
  };
  const card = (id: string, name: string, is_agent = false): ProjectCardData => ({
    id, name, is_agent, name_customized: true, visibility: "normal", kind: "directory_group",
    path_count: 1, missing_path_count: 0, workstream_count: 0, session_count: 0,
    representative_paths: [], search_paths: [], last_activity_at: null, updated_at: "2026-01-01T00:00:00Z",
  });
  vi.mocked(api.getTeam).mockResolvedValue(team);
  vi.mocked(api.listProjectCards).mockResolvedValue([card("p1", "NoEnding"), card("p2", "文档"), card("agent", "Ned", true)]);
  vi.mocked(api.changeTeam).mockImplementation(async (_version, edit) => {
    if (edit.action !== "set_projects") throw new Error("预期编辑关联项目");
    return { ...team, revision: "r2", project_ids: edit.project_ids };
  });
  render(<TeamDetailView teamId={team.id} navigate={navigate} />);
  expect(await screen.findByText("尚未关联项目。")).toBeTruthy();
  const edit = screen.getByRole("button", { name: "编辑关联项目" });
  fireEvent.click(edit);
  const picker = within(screen.getByRole("dialog", { name: "编辑关联项目" }));
  fireEvent.click(await picker.findByRole("checkbox", { name: "NoEnding" }));
  fireEvent.click(picker.getByRole("checkbox", { name: "文档" }));
  expect(picker.queryByRole("checkbox", { name: "Ned" })).toBeNull();
  fireEvent.click(picker.getByRole("button", { name: "确定" }));
  expect(api.changeTeam).toHaveBeenLastCalledWith({ id: "team", revision: "r1" }, {
    action: "set_projects", project_ids: ["p1", "p2"],
  });
  fireEvent.click(await within(await screen.findByRole("region", { name: "关联项目列表" })).findByRole("button", { name: "NoEnding" }));
  expect(navigate).toHaveBeenCalledWith({ view: "project", projectId: "p1", initialTitle: "NoEnding" });
  fireEvent.click(edit);
  fireEvent.click(await screen.findByRole("checkbox", { name: "NoEnding", checked: true }));
  fireEvent.click(screen.getByRole("checkbox", { name: "文档", checked: true }));
  fireEvent.click(screen.getByRole("button", { name: "确定" }));
  expect(await screen.findByText("尚未关联项目。")).toBeTruthy();
  expect(api.changeTeam).toHaveBeenLastCalledWith({ id: "team", revision: "r2" }, {
    action: "set_projects", project_ids: [],
  });
});

it("counts distinct members in the card title and opens their agent project", async () => {
  const navigate = vi.fn();
  const position = { ...template, template: null, customized: false };
  vi.mocked(api.getTeam).mockResolvedValue({
    id: "team", revision: "r1", name: "发布组", description: "", guidelines: "", project_ids: [],
    positions: [
      { ...position, id: "review", name: "验收", members: ["reviewer", "former", "removed"] },
      { ...position, id: "record", name: "记录", members: ["reviewer"] },
    ],
  });
  vi.mocked(api.listTeamAgents).mockResolvedValue([
    { id: "reviewer", project_id: "review-project", name: "测试员", archived: false },
    { id: "former", project_id: "archived-project", name: "旧成员", archived: true },
    { id: "other-archived", project_id: "unassigned-project", name: "归档候选人", archived: true },
  ]);
  render(<TeamDetailView teamId="team" navigate={navigate} />);

  expect(await screen.findByRole("heading", { name: "成员（3）" })).toBeTruthy();
  const members = within(screen.getByRole("region", { name: "团队成员" }));
  fireEvent.click(await members.findByRole("button", { name: "测试员 验收、记录" }));
  expect(navigate).toHaveBeenLastCalledWith({
    view: "project", projectId: "review-project", initialTitle: "测试员", entry: "agent", fromAgents: true,
  });
  fireEvent.click(members.getByRole("button", { name: "旧成员 验收" }));
  expect(navigate).toHaveBeenLastCalledWith({
    view: "project", projectId: "archived-project", initialTitle: "旧成员", entry: "agent", fromAgents: true,
  });
  expect(members.getByText("不可用的智能体 · removed")).toBeTruthy();
  expect(members.queryByRole("button", { name: /不可用的智能体/ })).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "分配智能体到 验收" }));
  const assignment = within(screen.getByRole("dialog", { name: "分配智能体" }));
  expect(assignment.getByRole("checkbox", { name: "旧成员（已归档）", checked: true })).toBeTruthy();
  expect(assignment.queryByRole("checkbox", { name: /归档候选人/ })).toBeNull();
});

it("filters staffing independently of template prompts and combines both boards' filters with search", async () => {
  const role = { ...template, template, customized: false };
  const team = { id: "t", revision: "1", name: "发布组", description: "", guidelines: "", project_ids: [] };
  vi.mocked(api.listTeams).mockResolvedValue({ teams: [
    { ...team, positions: [{ ...role, members: [] }] },
    { ...team, id: "filled", name: "验收组", positions: [{ ...role, members: ["agent"] }] },
    { ...team, id: "empty", name: "新组", positions: [] },
  ], unreadable_teams: [] });
  vi.mocked(api.listRoleTemplates).mockResolvedValue({ templates: [
    template, { ...template, id: "blank", template_name: "待完善模板", prompt: "  " },
  ], unreadable_templates: [] });
  render(<Workspace initialRoute={{ view: "team-roles" }} />);
  await screen.findByText("发布组");
  for (const [option, teamName] of [["职位均已配备", "验收组"], ["尚未设立职位", "新组"], ["有空缺职位", "发布组"]]) {
    fireEvent.click(screen.getByRole("button", { name: /^职位配备：/ }));
    fireEvent.click(screen.getByRole("option", { name: option }));
    expect(screen.getByText(teamName)).toBeTruthy();
    expect(screen.getByText("显示 1 / 共 3 项")).toBeTruthy();
  }
  fireEvent.click(screen.getByRole("button", { name: "职位模板" }));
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
  fireEvent.click(screen.getByRole("button", { name: "团队" }));
  expect(screen.getByRole("button", { name: "职位配备：有空缺职位" })).toBeTruthy();
});
