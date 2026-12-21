import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach,beforeEach,expect,it,vi } from "vitest";
import { api } from "../../api";
import WorkstreamFormModal from "./WorkstreamFormModal";
import type { ProjectCardData,Workstream } from "../../types";
vi.mock("../../api",()=>({api:{listProjectCards:vi.fn(),taskWrite:vi.fn(),taskRead:vi.fn().mockResolvedValue({}),addProjectPath:vi.fn()}}));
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
  await waitFor(()=>expect(api.taskWrite).toHaveBeenCalledWith("task_create",expect.objectContaining({title:"新任务",project_ids:["p"]}),expect.any(String)));
});
it("allows removing the preset project before creation",async()=>{
  render(<WorkstreamFormModal onClose={vi.fn()} initialProjectId="p"/>);
  fireEvent.click(await screen.findByRole("button",{name:"移除项目 聊天项目"}));
  fireEvent.change(screen.getByRole("textbox",{name:"标题"}),{target:{value:"独立任务"}});
  fireEvent.submit(screen.getByRole("textbox",{name:"标题"}).closest("form")!);
  await waitFor(()=>expect(api.taskWrite).toHaveBeenCalledWith("task_create",expect.objectContaining({title:"独立任务",project_ids:[]}),expect.any(String)));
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
  expect(screen.queryByRole("checkbox",{name:"Mom"})).toBeNull();
  expect(screen.queryByRole("checkbox",{name:"旧目录"})).toBeTruthy();
  expect(checkbox).toHaveProperty("checked", false);
  fireEvent.click(checkbox);
  expect(checkbox).toHaveProperty("checked", true);
  fireEvent.click(screen.getByRole("button", { name: "确定" }));
  expect(screen.getByRole("button", { name: "移除项目 后端服务" })).toBeTruthy();
  expect(screen.queryByRole("button", { name: "选择关注者" })).toBeNull();
  expect(api.taskWrite).not.toHaveBeenCalled();
  fireEvent.submit(screen.getByRole("textbox", { name: "标题" }).closest("form")!);
  await waitFor(() => expect(api.taskWrite).toHaveBeenCalledWith("task_create",expect.objectContaining({title:"多项目任务",project_ids:["p2"]}),expect.any(String)));
});
