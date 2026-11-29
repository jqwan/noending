import { useEffect, useState } from "react";
import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { api } from "../../api";
import { EVT_REMOVED, removedTargets, type RemovedTargets } from "../../app/removedTargets";
import Router from "../../app/Router";
import type { Route } from "../../app/routes";
import { clearReadResources } from "../../hooks/readResource";
import { viewState } from "../../hooks/useViewState";
import type { RoleTemplate, RoleTemplateApplications, Team } from "../../types";

vi.mock("../../api", () => ({ api: {
  listRoleTemplates: vi.fn(), getRoleTemplate: vi.fn(), saveRoleTemplate: vi.fn(), deleteRoleTemplate: vi.fn(),
  roleTemplateApplications: vi.fn(), applyRoleTemplate: vi.fn(),
  listTeams: vi.fn(), getTeam: vi.fn(), createTeam: vi.fn(), changeTeam: vi.fn(), deleteTeam: vi.fn(),
  listExtractionAgents: vi.fn(),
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

beforeEach(() => {
  vi.resetAllMocks(); clearReadResources(); viewState.clear(); localStorage.clear();
  removedTargets.teams.clear();
  removedTargets.roleTemplates.clear();
  vi.mocked(api.listTeams).mockResolvedValue({ teams: [], unreadable_teams: [] });
  vi.mocked(api.listRoleTemplates).mockResolvedValue({ templates: [], unreadable_templates: [] });
  vi.mocked(api.listExtractionAgents).mockResolvedValue([]);
});
afterEach(cleanup);

it("opens a named template from its subboard, edits details and previews both kinds of application", async () => {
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
    applications: [{
      project_id: "p-b", agent_name: "乙",
      role: { ...template, name: "专用职位", id: "role-b", revision: "role-rev4", prompt: "自定义", template: current, customized: true },
    }],
    team_applications: [{
      team_id: "release", team_name: "发布组",
      role: { ...template, name: "本地职位名", id: "role-a", revision: "role-rev1", prompt: "旧版", template: current, customized: false },
    }],
    unreadable_archives: [], unreadable_teams: [],
  }));

  render(<Workspace initialRoute={{ view: "team-roles" }} />);
  await screen.findByText("还没有团队。");
  const heading = screen.getByRole("heading", { name: "团队与角色" });
  fireEvent.click(screen.getByRole("button", { name: "职位模板" }));
  expect(screen.getByRole("heading", { name: "团队与角色" })).toBe(heading);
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
  const apply = screen.getByRole("button", { name: "批量应用" });
  await waitFor(() => expect(apply).toHaveProperty("disabled", false));
  fireEvent.click(apply);
  expect(await screen.findByRole("checkbox", { name: "发布组 · 本地职位名", checked: true })).toBeTruthy();
  expect(screen.getByRole("checkbox", { name: "乙 · 专用职位", checked: false })).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: "应用到 1 个职位" }));
  expect(api.applyRoleTemplate).toHaveBeenCalledWith({ id: "template", revision: "t-rev2" }, [], [
    { team_id: "release", id: "role-a", revision: "role-rev1" },
  ]);
  await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  fireEvent.click(screen.getByRole("button", { name: "删除模板" }));
  fireEvent.click(screen.getByRole("button", { name: "确认删除模板" }));
  await screen.findByText("还没有职位模板。");
  expect(screen.getByRole("button", { name: "职位模板", pressed: true })).toBeTruthy();
});

it("creates a team, fills and vacates a job from a template, and adds an independent job", async () => {
  let team: Team | null = null;
  let revision = 0;
  vi.mocked(api.listRoleTemplates).mockResolvedValue({ templates: [template], unreadable_templates: [] });
  vi.mocked(api.listExtractionAgents).mockResolvedValue([{ id: "reviewer", name: "小诺" }]);
  vi.mocked(api.createTeam).mockImplementation(async input => team = { ...input, id: "team", revision: "r0", positions: [] });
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

  fireEvent.click(screen.getByRole("button", { name: "从模板添加" }));
  fireEvent.click(await screen.findByRole("button", { name: "选择模板 通用审阅" }));
  expect(screen.getByRole("textbox", { name: "职位名称" })).toHaveProperty("value", "审阅者");
  fireEvent.change(screen.getByRole("textbox", { name: "职位名称" }), { target: { value: "发布验收" } });
  fireEvent.click(screen.getByRole("button", { name: "保存职位" }));
  const positions = await screen.findByRole("region", { name: "团队职位列表" });
  expect(within(positions).getByText("空缺")).toBeTruthy();
  const fill = within(positions).getByRole("button", { name: "分配智能体到 发布验收" });
  fireEvent.click(fill);
  fireEvent.click(await screen.findByRole("checkbox", { name: "小诺" }));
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
  expect(team!.positions[1].template).toBeNull();
});
