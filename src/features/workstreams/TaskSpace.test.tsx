import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { api } from "../../api";
import { clearReadResources } from "../../hooks/readResource";
import { viewState } from "../../hooks/useViewState";
import TaskFlow from "./TaskFlow";
import TaskDocuments from "./TaskDocuments";
import TaskSubpageTabs from "./TaskSubpageTabs";
import type { DocumentView, FlowItem, Overview } from "./taskSpace";

const item: FlowItem = {
  id:"one", title:"验证同步", status:"review", executor_name:"Ned", executor_id:"s", criteria:"已登录",
  assignment_version:3, invitee_id:null, claimed_at:null, progress:"已提交", next_step:"需验收", revision:4,
  description:"", blocker:"", pinned:false, review:null, submission:{id:42, item_id:"one", kind:"submit",
    session_id:"s",created_at:"2026-12-20", data:{text:"平台验证",version:"build-2"}},
};
const task: Overview = {
  task_id:"task", updated_at:"2026-12-20", status:"active", priority:"normal", criteria:"", due_at:null,
  counts:{total:2,pending:0,active:0,blocked:1,review:1,cancelled:0,completed:0},
  items:[{...item,id:"two",title:"检查窗口",status:"blocked",pinned:true,blocker:"等待重启"},item],
};
const document: DocumentView = {
  title:"验收计划", body:"## 任务步骤\n![外部](https://example.invalid/not-loaded.png)", id:"doc",
  version:2, current_version:2, item_ids:["one"], author:null, summary:"", updated_at:"2026-12-20",
  can_edit:true,versions:[2,1].map(version => ({version,author:null,summary:"修改",created_at:"2026-12-20"})),
};
beforeEach(() => {
  clearReadResources(); viewState.clear(); localStorage.clear();
  vi.spyOn(api,"listTaskItems").mockResolvedValue(task.items.map(i => ({...i,task_id:"task",details:[],created_at:"",updated_at:""})));
  vi.spyOn(api,"taskSpaceRead").mockImplementation(async (_,query) => {
    switch (query.kind) {
      case "lead_candidates": return {sessions:[{id:"chosen", label:"Mora · Codex · chosen"}]};
      case "history": return {activities:[],has_more:false};
      case "documents": return {items:[document],more:false};
      case "document": return query.version === 1 ? {...document,version:1,body:"上一版"} : document;
      default: return task;
    }
  });
  vi.spyOn(api,"taskSpaceWrite").mockResolvedValue({id:"doc",version:3});
});
afterEach(() => { cleanup(); vi.restoreAllMocks(); });

it("keeps pinned dynamics unique, displays status filters and sends the version actually reviewed", async () => {
  render(<TaskFlow task={task} id="task" archived={false} openDoc={vi.fn()} navigate={vi.fn()}>{null}</TaskFlow>);
  const rows = screen.getByRole("region",{name:"当前动态列表"});
  expect(within(rows).getAllByRole("button").map(b => b.getAttribute("aria-label"))).toEqual(["查看动态：检查窗口","查看动态：验证同步"]);
  fireEvent.click(await screen.findByRole("button",{name:"筛选事项状态：全部状态"}));
  fireEvent.click(screen.getByRole("option",{name:"待验收"}));
  const items = screen.getByRole("region",{name:"任务事项内容"});
  expect(within(items).queryByText("检查窗口")).toBeNull();
  fireEvent.click(within(rows).getByRole("button",{name:"查看动态：验证同步"}));
  fireEvent.click(screen.getByRole("button",{name:"验收成果"}));
  fireEvent.change(screen.getByLabelText("验收范围与结论"),{target:{value:"通过"}});
  fireEvent.click(screen.getByRole("button",{name:"保存"}));
  expect(api.taskSpaceWrite).not.toHaveBeenCalled();
  fireEvent.click(screen.getByRole("button",{name:"通过 build-2"}));
  fireEvent.click(await screen.findByRole("button",{name:/证据文档/}));
  fireEvent.click(screen.getByRole("option",{name:/验收计划/}));
  fireEvent.click(screen.getByRole("button",{name:"保存"}));
  await waitFor(() => expect(api.taskSpaceWrite).toHaveBeenCalledWith("task",expect.objectContaining({
    kind:"review",submission_id:42,approved:true,item_id:"one",document_id:"doc",document_version:2,
  }),expect.any(String)));
});

it("retains document draft after a conflict and replays an identical request without fetching external images", async () => {
  vi.mocked(api.taskSpaceWrite).mockRejectedValueOnce(new Error("版本冲突"));
  const view = render(<TaskDocuments taskId="task" task={task} archived={false}/>);
  fireEvent.click(await screen.findByText("验收计划"));
  fireEvent.click(await screen.findByRole("button",{name:"编辑文档"}));
  fireEvent.change(screen.getByRole("textbox",{name:"文档正文"}),{target:{value:"我的修改"}});
  fireEvent.click(screen.getByRole("checkbox",{name:"检查窗口"}));
  fireEvent.click(screen.getByRole("button",{name:"保存文档"}));
  await screen.findByText(/版本冲突/);
  screen.getByDisplayValue("我的修改");
  expect(view.container.querySelector("img")).toBeNull();
  fireEvent.click(screen.getByRole("button",{name:"保存文档"}));
  await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  const calls = vi.mocked(api.taskSpaceWrite).mock.calls;
  expect(calls[0]).toEqual(calls[1]);
  expect(calls[0][1]).toMatchObject({kind:"save_document",base_version:2,id:"doc",body:"我的修改",item_ids:["one","two"]});
});

it("opens the documents route, compares an old version and restores only after confirmation", async () => {
  const navigate = vi.fn();
  render(<><TaskSubpageTabs workstreamId="task" navigate={navigate}/><TaskDocuments taskId="task" task={task} archived={false}/></>);
  fireEvent.click(within(screen.getByRole("group",{name:"任务子页"})).getByRole("button",{name:"共享文档"}));
  expect(navigate).toHaveBeenCalledWith(expect.objectContaining({entry:"documents",workstreamId:"task"}));
  fireEvent.click(await screen.findByText("验收计划"));
  fireEvent.click(await screen.findByRole("button",{name:/文档版本/}));
  fireEvent.click(screen.getByRole("option",{name:/v1/}));
  await screen.findByText("上一版");
  screen.getByText("查看中 v1");
  screen.getByText("最新 v2");
  await screen.findByRole("heading",{name:"任务步骤"});
  fireEvent.click(screen.getByRole("button",{name:"恢复为新版"}));
  expect(api.taskSpaceWrite).not.toHaveBeenCalled();
  fireEvent.click(screen.getByRole("button",{name:"确认恢复"}));
  await waitFor(() => expect(api.taskSpaceWrite).toHaveBeenCalledWith("task",{kind:"restore_document",id:"doc",base_version:2,version:1},expect.any(String)));
});

it("keeps archived documents and items readable without showing write controls", async () => {
  render(<TaskFlow task={task} id="task" archived openDoc={vi.fn()} navigate={vi.fn()}>
    <TaskDocuments taskId="task" task={task} archived/>
  </TaskFlow>);
  fireEvent.click(await screen.findByText("验收计划"));
  await screen.findByRole("heading",{name:"任务步骤"});
  expect(screen.queryByRole("button",{name:/编辑事项|编辑文档|设置任务|新增事项|新建文档/})).toBeNull();
});

it("chooses a session by name and keeps the prior assignment identity on handoff", async () => {
  vi.spyOn(api,"listSessions").mockResolvedValue([
    {id:"new",title:"复核客户端",agent:"codex",cwd:"/client",archived_at:null},
    {id:"archived",title:"已归档客户端",agent:"codex",cwd:"/client",archived_at:"2026-12-19"},
  ] as Awaited<ReturnType<typeof api.listSessions>>);
  render(<TaskFlow task={task} id="task" archived={false} openDoc={vi.fn()} navigate={vi.fn()}>{null}</TaskFlow>);
  fireEvent.click(screen.getByRole("button",{name:"查看动态：检查窗口"}));
  fireEvent.click(screen.getByRole("button",{name:"发起交接"}));
  fireEvent.change(screen.getByLabelText("搜索执行会话"),{target:{value:"客户端"}});
  fireEvent.click(await screen.findByText("复核客户端"));
  expect(screen.queryByText("已归档客户端")).toBeNull();
  fireEvent.change(screen.getByLabelText(/待验证范围/),{target:{value:"请复核客户端"}});
  fireEvent.click(screen.getByRole("button",{name:"保存"}));
  await waitFor(() => expect(api.taskSpaceWrite).toHaveBeenCalledWith("task",{
    kind:"handoff",item_id:"two",target_id:"new",assignment_version:3,executor_id:"s",text:"请复核客户端",
  },expect.any(String)));
});

it("changes only the task settings the user edited", async () => {
  render(<TaskFlow task={task} id="task" archived={false} openDoc={vi.fn()} navigate={vi.fn()}>{null}</TaskFlow>);
  fireEvent.click(screen.getByRole("button",{name:"设置任务"}));
  fireEvent.change(screen.getByLabelText("验收标准"),{target:{value:"跨端通过"}});
  fireEvent.click(screen.getByRole("button",{name:"保存"}));
  await waitFor(() => expect(api.taskSpaceWrite).toHaveBeenCalledWith("task",{
    kind:"configure",criteria:"跨端通过",
  },expect.any(String)));
});

it("sets an explicit lead and lets the user clear a stale session without changing the task owner", async () => {
  const view = render(<TaskFlow task={task} id="task" archived={false} openDoc={vi.fn()} navigate={vi.fn()}>{null}</TaskFlow>);
  fireEvent.click(screen.getByRole("button",{name:"设置任务"}));
  fireEvent.click(await screen.findByRole("button",{name:/负责会话：不指定负责会话/}));
  fireEvent.click(screen.getByRole("option",{name:/Mora · Codex · chosen/}));
  fireEvent.click(screen.getByRole("button",{name:"保存"}));
  await waitFor(() => expect(api.taskSpaceWrite).toHaveBeenCalledWith("task",{
    kind:"configure",lead_session_id:"chosen",
  },expect.any(String)));
  view.unmount();
  render(<TaskFlow task={{...task,lead_unavailable:true}} id="task" archived={false} openDoc={vi.fn()} navigate={vi.fn()}>{null}</TaskFlow>);
  screen.getByText(/负责会话已失效/);
  fireEvent.click(screen.getByRole("button",{name:"设置任务"}));
  fireEvent.click(await screen.findByRole("button",{name:/负责会话：原会话已失效/}));
  fireEvent.click(screen.getByRole("option",{name:"不指定负责会话"}));
  fireEvent.click(screen.getByRole("button",{name:"保存"}));
  await waitFor(() => expect(api.taskSpaceWrite).toHaveBeenCalledWith("task",{
    kind:"configure",lead_session_id:null,
  },expect.any(String)));
});

it("reviews v42 against submitted evidence v2 even after v3 exists, and folds the prior v41 return", async () => {
  const resubmission: FlowItem = {...item,
    submission:{...item.submission!,id:43,data:{text:"本次交付",version:"v42",evidence:"签名通过",document_id:"doc",document_version:2}},
    review:{...item.submission!,kind:"review",id:41,data:{version:"v41",text:"复测客户端",approved:false}},
  };
  const latest = {...document,version:3,current_version:3,body:"新证据"};
  vi.mocked(api.taskSpaceRead).mockImplementation(async (_,query) => {
    if (query.kind === "document") return query.version === 2 ? {...document,current_version:3,body:"实际提交的旧证据"} : latest;
    if (query.kind === "documents") return {items:[latest],more:false};
    return {activities:[],has_more:false};
  });
  render(<TaskFlow task={{...task,items:[task.items[0],resubmission]}} id="task" archived={false} openDoc={vi.fn()} navigate={vi.fn()}>{null}</TaskFlow>);
  fireEvent.click(screen.getByRole("button",{name:"待验收 1"}));
  expect(screen.queryByRole("button",{name:"查看动态：检查窗口"})).toBeNull();
  fireEvent.click(screen.getByRole("button",{name:"查看动态：验证同步"}));
  fireEvent.click(screen.getByRole("button",{name:"验收成果"}));
  const modal = within(screen.getByRole("dialog",{name:"验收成果"}));
  modal.getByText("本次交付");
  modal.getByText("事项 · 已登录");
  modal.getByText(/签名通过/);
  expect(modal.getByText(/上次验收 · v41/).closest("details")?.open).toBe(false);
  fireEvent.click(modal.getByRole("button",{name:"查看证据 v2"}));
  await modal.findByText("实际提交的旧证据");
  expect(modal.queryByText("新证据")).toBeNull();
  expect(modal.getByRole("button",{name:"通过 v42"}).getAttribute("aria-pressed")).toBe("false");
  fireEvent.click(modal.getByRole("button",{name:"退回 v42"}));
  fireEvent.change(modal.getByLabelText("验收范围与结论"),{target:{value:"需复测"}});
  fireEvent.click(modal.getByRole("button",{name:"保存"}));
  await waitFor(() => expect(api.taskSpaceWrite).toHaveBeenCalledWith("task",expect.objectContaining({
    kind:"review",submission_id:43,approved:false,item_id:"one",
  }),expect.any(String)));
});
