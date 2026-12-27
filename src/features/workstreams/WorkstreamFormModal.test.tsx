import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach,beforeEach,expect,it,vi } from "vitest";
import { api } from "../../api";
import WorkstreamFormModal from "./WorkstreamFormModal";
import type { ProjectCardData,Workstream } from "../../types";
vi.mock("../../api",()=>({api:{listProjectCards:vi.fn(),taskProjects:vi.fn().mockResolvedValue([]),taskWrite:vi.fn(),taskRead:vi.fn().mockResolvedValue({}),addProjectPath:vi.fn()}}));
vi.mock("@tauri-apps/plugin-dialog",()=>({open:vi.fn()}));
const task:Workstream={id:"t",title:"任务",description:"目标",visibility:"normal",created_at:"",updated_at:""};
const project={id:"p",name:"聊天项目",kind:"directory_group",purpose:"chat",search_paths:["/one","/two"]} as ProjectCardData;
beforeEach(()=>{vi.clearAllMocks();vi.mocked(api.listProjectCards).mockResolvedValue([project]);vi.mocked(api.taskWrite).mockResolvedValue(task);});
afterEach(cleanup);
it("creates with explicit project ids, including chat projects",async()=>{
  render(<WorkstreamFormModal onClose={vi.fn()} initialProjectId="p"/>);
  expect(screen.getAllByRole("textbox")).toHaveLength(2);
  fireEvent.change(screen.getByRole("textbox",{name:"标题"}),{target:{value:"新任务"}});
  fireEvent.submit(screen.getByRole("textbox",{name:"标题"}).closest("form")!);
  await waitFor(()=>expect(api.taskWrite).toHaveBeenCalledWith("task_create",{title:"新任务",description:"",project_ids:["p"]},expect.any(String)));
});
it("requires a project even if the preset project is removed",async()=>{
  render(<WorkstreamFormModal onClose={vi.fn()} initialProjectId="p"/>);
  fireEvent.click(await screen.findByRole("button",{name:"移除项目 聊天项目"}));
  fireEvent.change(screen.getByRole("textbox",{name:"标题"}),{target:{value:"独立任务"}});
  fireEvent.submit(screen.getByRole("textbox",{name:"标题"}).closest("form")!);
  expect(screen.getByRole("button", {name:"创建"})).toHaveProperty("disabled",true);
  expect(api.taskWrite).not.toHaveBeenCalled();
});
it("editing retains selected project ids even when its directory set changes",async()=>{
  render(<WorkstreamFormModal workstream={task} projects={[{id:"p",name:"聊天项目"}]} onClose={vi.fn()}/>);
  fireEvent.change(screen.getByRole("textbox",{name:"标题"}),{target:{value:"更新标题"}});
  fireEvent.click(screen.getByRole("button",{name:"保存"}));
  await waitFor(()=>expect(api.taskWrite).toHaveBeenCalledWith("task_update",expect.objectContaining({task_id:"t",title:"更新标题"}),expect.any(String)));
});
it("keeps failed saves open with actionable error",async()=>{
  vi.mocked(api.taskWrite).mockRejectedValue(new Error("项目已删除"));
  render(<WorkstreamFormModal onClose={vi.fn()} initialProjectId="p"/>);
  fireEvent.change(screen.getByRole("textbox",{name:"标题"}),{target:{value:"任务"}});
  fireEvent.submit(screen.getByRole("textbox",{name:"标题"}).closest("form")!);
  expect((await screen.findByRole("alert")).textContent).toContain("项目已删除");
  expect(screen.getByRole("dialog")).toBeTruthy();
});
it("opens project multi-select list and allows toggling projects", async () => {
  const secondProject = { id: "p2", name: "后端服务" } as ProjectCardData;
  vi.mocked(api.listProjectCards).mockResolvedValue([project, secondProject, {...project,id:"mom-project",name:"Mom",is_agent:true},{...project,id:"noending-system",name:"旧目录"}]);
  render(<WorkstreamFormModal onClose={vi.fn()} />);
  fireEvent.change(screen.getByRole("textbox", { name: "标题" }), { target: { value: "多项目任务" } });
  fireEvent.click(screen.getByRole("button", { name: "添加关联项目" }));
  const checkbox = await screen.findByRole("checkbox", { name: "后端服务" });
  const agent = screen.getByRole("checkbox",{name:"Mom"});
  expect(agent).toHaveProperty("disabled", false);
  expect(screen.queryByRole("checkbox",{name:"旧目录"})).toBeNull();
  expect(checkbox).toHaveProperty("checked", false);
  fireEvent.click(checkbox);
  expect(checkbox).toHaveProperty("checked", true);
  fireEvent.click(agent);
  expect(agent).toHaveProperty("checked", true);
  fireEvent.click(screen.getByRole("button", { name: "确定" }));
  expect(screen.getByRole("button", { name: "移除项目 后端服务" })).toBeTruthy();
  expect(screen.queryByRole("button", { name: "选择关注者" })).toBeNull();
  expect(api.taskWrite).not.toHaveBeenCalled();
  fireEvent.submit(screen.getByRole("textbox", { name: "标题" }).closest("form")!);
  await waitFor(() => expect(api.taskWrite).toHaveBeenCalledWith("task_create",expect.objectContaining({title:"多项目任务",project_ids:["p2","mom-project"]}),expect.any(String)));
});

it("keeps same-name projects separate and saves only explicitly chosen personal addresses", async () => {
  vi.mocked(api.taskProjects).mockResolvedValueOnce([
    { id: "peer:west:p", name: "聊天项目", workspace: "西侧", matching_project_ids: [] },
    { id: "peer:east:p", name: "聊天项目", workspace: "东侧", matching_project_ids: ["p"] },
  ]);
  render(<WorkstreamFormModal onClose={vi.fn()} initialProjectId="p" />);
  fireEvent.change(screen.getByRole("textbox", { name: "标题" }), { target: { value: "联合检查" } });
  await screen.findByRole("button", { name: "移除项目 聊天项目" });
  fireEvent.click(screen.getByRole("checkbox", { name: /自动创建开发分支/ }));
  fireEvent.click(screen.getByRole("button", { name: "添加关联项目" }));
  const picker = within(screen.getByRole("dialog", { name: "选择关联项目" }));
  const east = await screen.findByRole("checkbox", { name: "聊天项目 · 东侧" });
  const west = screen.getByRole("checkbox", { name: "聊天项目 · 西侧" });
  expect(picker.getAllByRole("checkbox")).toEqual([screen.getByRole("checkbox", {name: "聊天项目"}), east, west]);
  expect(east).toHaveProperty("checked", false);
  expect(screen.getByText("与已选本机项目同仓库")).toBeTruthy();
  fireEvent.change(screen.getByRole("textbox", { name: "搜索项目" }), { target: { value: "东侧" } });
  expect(picker.getAllByRole("checkbox")).toEqual([east]);
  fireEvent.click(east);
  fireEvent.click(screen.getByRole("button", { name: "确定" }));
  await screen.findByRole("button", { name: "移除项目 聊天项目 · 东侧" });
  expect(screen.queryByRole("checkbox", { name: /自动创建开发分支/ })).toBeNull();
  expect(screen.getByRole("img", { name: "来自 东侧" }).title).toContain("来自 东侧");
  fireEvent.click(screen.getByRole("button", { name: "创建" }));
  await waitFor(() => expect(api.taskWrite).toHaveBeenCalledWith("task_create",
    { title: "联合检查", description: "", project_ids: ["p", "peer:east:p"] }, expect.any(String)));
});

it("preserves an unavailable address while editing local associations after a failed directory read", async () => {
  vi.mocked(api.taskProjects).mockRejectedValueOnce(new Error("断线"));
  render(<WorkstreamFormModal onClose={vi.fn()} workstream={{...task, version: 4}}
    projects={[{ id: "peer:old:p", name: "旧项目" }]} />);
  fireEvent.click(screen.getByRole("button", { name: "添加关联项目" }));
  await screen.findByText(/互联项目读取失败/);
  expect(screen.getByRole("button", {name: "确定"})).toHaveProperty("disabled",true);
  const saved = screen.getByRole("checkbox", { name: /旧项目/ });
  expect(saved).toHaveProperty("checked", true);
  fireEvent.click(screen.getByRole("button", { name: "重试读取" }));
  await screen.findByText("远程项目暂不可用");
  expect(screen.getByRole("checkbox", { name: /旧项目/ })).toHaveProperty("checked", true);
  fireEvent.click(screen.getByRole("checkbox", { name: "聊天项目" }));
  fireEvent.click(screen.getByRole("button", { name: "确定" }));
  await screen.findByRole("button", { name: "移除项目 聊天项目" });
  fireEvent.click(screen.getByRole("button", { name: "保存" }));
  await waitFor(() => expect(api.taskWrite).toHaveBeenCalledWith("task_update",
    { task_id: "t", version: 4, project_ids: ["peer:old:p", "p"] }, expect.any(String)));
});

it("mixes agent, ordinary and linked projects while requiring a local selection", async () => {
  const agent = { ...project, id:"agent", name:"Mora", is_agent:true };
  vi.mocked(api.listProjectCards).mockResolvedValue([project, agent, { ...agent, id:"other", name:"Ned" }]);
  vi.mocked(api.taskProjects).mockResolvedValueOnce([{ id:"peer:east:p", name:"远程代码", workspace:"东侧", is_agent:true, matching_project_ids:[] }]);
  render(<WorkstreamFormModal onClose={vi.fn()} />);
  fireEvent.change(screen.getByRole("textbox",{name:"标题"}), {target:{value:"自检"}});
  expect(screen.getByRole("button",{name:"创建"})).toHaveProperty("disabled",true);
  fireEvent.click(screen.getByRole("button",{name:"添加关联项目"}));
  const confirm = screen.getByRole("button",{name:"确定"});
  expect(confirm).toHaveProperty("disabled",true);
  const remote = await screen.findByRole("checkbox",{name:"远程代码 · 东侧"});
  const mora = await screen.findByRole("checkbox",{name:"Mora"});
  fireEvent.click(remote);
  expect(confirm).toHaveProperty("disabled",true);
  expect(screen.getByText(/至少选择一个本地项目/)).toBeTruthy();
  fireEvent.click(mora);
  expect(confirm).toHaveProperty("disabled",false);
  fireEvent.click(screen.getByRole("checkbox",{name:"聊天项目"}));
  fireEvent.click(screen.getByRole("checkbox",{name:"Ned"}));
  expect(screen.getByRole("button",{name:"新增项目"})).toHaveProperty("disabled",false);
  fireEvent.click(confirm);
  await screen.findByRole("button",{name:"移除项目 远程代码 · 东侧"});
  fireEvent.click(screen.getByRole("button",{name:"移除项目 Mora"}));
  expect(screen.getByRole("button",{name:"添加关联项目"})).toBeTruthy();
  fireEvent.click(screen.getByRole("button",{name:"创建"}));
  await waitFor(()=>expect(api.taskWrite).toHaveBeenCalledWith("task_create",
    {title:"自检",description:"",project_ids:["peer:east:p","p","other"]},expect.any(String)));
});

it("lets a legacy task choose an agent project but never save empty", async () => {
  vi.mocked(api.listProjectCards).mockResolvedValue([project,{...project,id:"agent",name:"Mora",is_agent:true}]);
  render(<WorkstreamFormModal onClose={vi.fn()} workstream={{...task,version:2}} />);
  const save = screen.getByRole("button",{name:"保存"});
  expect(save).toHaveProperty("disabled",true);
  fireEvent.submit(save.closest("form")!);
  expect(api.taskWrite).not.toHaveBeenCalled();
  fireEvent.click(screen.getByRole("button",{name:"添加关联项目"}));
  const ordinary=await screen.findByRole("checkbox",{name:"聊天项目"});
  expect(ordinary).toHaveProperty("checked",false);
  fireEvent.click(screen.getByRole("checkbox",{name:"Mora"}));
  fireEvent.click(screen.getByRole("button",{name:"确定"}));
  await screen.findByRole("button",{name:"移除项目 Mora"});
  fireEvent.click(save);
  await waitFor(()=>expect(api.taskWrite).toHaveBeenCalledWith("task_update",
    {task_id:"t",version:2,project_ids:["agent"]},expect.any(String)));
});

it("requests a branch only for the chosen single local project, even without field edits", async () => {
  const create = render(<WorkstreamFormModal initialProjectId="p" onClose={vi.fn()} />);
  fireEvent.change(screen.getByRole("textbox", {name:"标题"}), {target:{value:"开发"}});
  const branch = () => screen.getByRole("checkbox", {name:/自动创建开发分支/});
  fireEvent.click(branch());
  fireEvent.click(screen.getByRole("button", {name:"创建"}));
  await waitFor(() => expect(api.taskWrite).toHaveBeenCalledWith("task_create",
    {title:"开发", description:"", project_ids:["p"], development:true}, expect.any(String)));
  create.unmount();
  const edit = render(<WorkstreamFormModal workstream={{...task, version:7}}
    projects={[project]} onClose={vi.fn()} />);
  fireEvent.click(branch());
  fireEvent.click(screen.getByRole("button", {name:"保存"}));
  await waitFor(() => expect(api.taskWrite).toHaveBeenCalledWith("task_update",
    {task_id:"t", version:7, development:true}, expect.any(String)));
  edit.unmount();
  render(<WorkstreamFormModal workstream={{...task, version:8,
    development:[{project_id:"p",branch:"dev",target:"main",state:"ready"}]}}
    projects={[project]} onClose={vi.fn()} />);
  await screen.findByRole("button", {name:"移除项目 聊天项目"});
  expect(screen.queryByRole("checkbox", {name:/自动创建开发分支/})).toBeNull();
});
