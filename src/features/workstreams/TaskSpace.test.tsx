import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { api } from "../../api";
import ToastHost from "../../components/Toast";
import { clearReadResources } from "../../hooks/readResource";
import { viewState } from "../../hooks/useViewState";
import { DetailPanelProvider } from "../../components/DetailLayout";
import Flow from "./TaskFlow";
import type { Dispatch, FlowItem, Overview } from "./taskSpace";

function TaskFlow(props: React.ComponentProps<typeof Flow>) {
  return <DetailPanelProvider kind="task" temporaryDrawer><Flow {...props} /></DetailPanelProvider>;
}

const item: FlowItem = {
  id:"one",title:"验证同步",status:"active",revision:4,
  blocked:false,self_completed:false,
};
const task: Overview = {
  id:"task",title:"测试任务",description:"",version:2,visibility:"normal",created_at:"",updated_at:"",last_activity_at:null,
  projects:[],priority:"normal",status:"active",can_manage:true,dispatches:[],activities:[],
  items:[{...item,id:"two",title:"检查窗口",blocked:true},item],
};
beforeEach(() => {
  clearReadResources(); viewState.clear(); localStorage.clear();
  vi.spyOn(api,"taskRead").mockResolvedValue(task);
  vi.spyOn(api,"taskWrite").mockResolvedValue({version:3});
});
afterEach(() => { cleanup(); vi.restoreAllMocks(); });

it("searches only eligible sessions and assigns a projectless session by its full ID", async () => {
  const id = "1234abcd-connected";
  vi.mocked(api.taskRead).mockResolvedValueOnce({items: [
    {session_id:"agent-session", project_name:"Mora", tool:"codex", title:"任务检查"},
    {session_id:id, project_name:null, tool:"pi", title:"任务检查"},
  ]});
  render(<TaskFlow task={{...task, status:"draft", projects:[{id:"agent",name:"Mora",is_agent:true}]}} navigate={vi.fn()} />);
  fireEvent.click(screen.getByRole("button", {name:"指定负责会话"}));
  const dialog = within(screen.getByRole("dialog", {name:"指定负责会话"}));
  const query = dialog.getByRole("textbox", {name:"搜索负责会话"});
  expect(document.activeElement).toBe(query);
  await dialog.findByRole("radiogroup", {name:"负责会话"});
  expect(api.taskRead).toHaveBeenCalledWith("task_leads", {task_id:task.id});
  expect(dialog.getAllByRole("radio")).toHaveLength(2);
  fireEvent.click(dialog.getByRole("radio", {name:/Mora/}));
  fireEvent.change(dialog.getByRole("textbox",{name:"交接说明"}),{target:{value:"继续复核"}});
  const submit = dialog.getByRole("button",{name:"指定并发信"});
  expect(submit).toHaveProperty("disabled",false);
  fireEvent.change(query,{target:{value:"connected"}});
  expect(dialog.getAllByRole("radio")).toHaveLength(1);
  expect(submit).toHaveProperty("disabled",true);
  fireEvent.click(dialog.getByRole("radio", {name:/任务检查 .*1234abcd · 独立会话/}));
  fireEvent.click(submit);
  await waitFor(() => expect(api.taskWrite).toHaveBeenCalledWith("task_transfer", {
    task_id:task.id, version:task.version, lead_session_id:id, text:"继续复核",
  }, expect.any(String)));
});

it("hands off directly to a different session and records the new lead", async () => {
  const navigate = vi.fn();
  const current = { ...task, lead_session_id: "lead", needs_takeover: true };
  render(<ToastHost />);
  vi.mocked(api.taskWrite).mockResolvedValueOnce({ handoff_sent: true });
  vi.mocked(api.taskRead).mockResolvedValueOnce({ items: [
    { session_id: "lead", title: "原会话", tool: "codex" },
    { session_id: "next-session", title: "新会话", tool: "pi" },
  ] });
  const view = render(<TaskFlow navigate={navigate} task={current} />);
  fireEvent.click(screen.getByRole("button", { name: "交接任务" }));
  const dialog = within(screen.getByRole("dialog", { name: "交接任务" }));
  dialog.getByText(/立即负责并收到交接信.*核实原执行已停止/);
  fireEvent.click(await dialog.findByRole("radio", { name: /新会话/ }));
  expect(dialog.queryByRole("radio", { name: /原会话/ })).toBeNull();
  const confirm = dialog.getByRole("button", { name: "交接并发信" });
  expect(confirm).toHaveProperty("disabled", true);
  fireEvent.change(dialog.getByRole("textbox", { name: "交接说明" }), { target: { value: " 检查新提交 " } });
  fireEvent.click(confirm);
  await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  expect(api.taskWrite).toHaveBeenCalledWith("task_transfer", {
    task_id: task.id, version: task.version, lead_session_id: "next-session", text: "检查新提交",
  }, expect.any(String));

  screen.getByText("已变更负责会话并发送交接信");
  const event = { kind:"task_transfer", created_at:"2026-12-19T12:00:00Z", actor:null, id:2,
    lead_session_id:"next-session" };
  view.rerender(<TaskFlow navigate={navigate} task={{ ...task, lead_session_id:"next-session", activities:[event] }} />);
  fireEvent.click(screen.getByRole("button",{name:"负责会话"}));
  expect(navigate).toHaveBeenCalledWith({view:"session",sessionId:"next-session"});
  fireEvent.click(screen.getByRole("button",{name:"活动记录"}));
  const log = within(screen.getByRole("dialog"));
  log.getByText("变更负责会话");
  log.getByText("用户");
  const target = log.getByRole("button", { name: "会话 · next-ses" });
  expect(target.title).toBe("next-session");
  fireEvent.click(target);
  expect(screen.queryByRole("dialog")).toBeNull();
  expect(navigate).toHaveBeenLastCalledWith({view:"session",sessionId:"next-session"});
});

it("completes self-managed work directly and keeps prior rounds after a retry", async () => {
  vi.mocked(api.taskWrite).mockRejectedValueOnce(new Error("更新失败"));
  const view = (selected: FlowItem) => <TaskFlow task={{...task,items:[selected],dispatches:[invalidated]}}
    navigate={vi.fn()} initialItem="one"/>;
  const ui=render(view(item));
  const complete = screen.getByRole("button",{name:"完成自办事项"});
  fireEvent.click(complete);
  expect(screen.queryByRole("dialog")).toBeNull();
  expect((await screen.findByRole("alert")).textContent).toContain("更新失败");
  fireEvent.click(complete);
  expect(complete).toHaveProperty("disabled",true);
  const request = vi.mocked(api.taskWrite).mock.calls[0][2];
  const action = ["item_update", {task_id:"task",item_id:"one",revision:4,status:"completed"}, request];
  expect(vi.mocked(api.taskWrite).mock.calls).toEqual([action,action]);
  ui.rerender(view({...item, revision:5, status:"completed", self_completed:true}));
  within(screen.getByRole("region",{name:"事项详情"})).getByText("负责人自办");
  within(screen.getByRole("region",{name:"任务事项列表"})).getByText("负责人自办");
  screen.getByRole("button",{name:/第 1 轮，已失效/});
  expect(screen.queryByRole("button",{name:"完成自办事项"})).toBeNull();
});

it("prevents self-completion until all active and unresolved rounds are cleared", () => {
  const view = (round: Dispatch) => <TaskFlow task={{...task,items:[item],dispatches:[round]}}
    navigate={vi.fn()} initialItem="one"/>;
  const ui=render(view({...invalidated,active:true,delivery:"queued",feedback:"none",stop_verified:false}));
  expect(screen.queryByRole("button",{name:"完成自办事项"})).toBeNull();
  ui.rerender(view({...invalidated,stop_verified:false}));
  expect(screen.queryByRole("button",{name:"完成自办事项"})).toBeNull();
  ui.rerender(view({...invalidated,delivery:"uncertain",stop_verified:false}));
  expect(screen.queryByRole("button",{name:"完成自办事项"})).toBeNull();
  ui.rerender(view(invalidated));
  screen.getByRole("button",{name:"完成自办事项"});
});

it("keeps blocked work active and hides cancelled items until selected, then permits reopening", async () => {
  const cancelled: FlowItem = {...item, status:"cancelled"};
  render(<TaskFlow task={{...task,items:[task.items[0],cancelled]}} navigate={vi.fn()} />);
  const list = within(screen.getByRole("region",{name:"任务事项列表"}));
  list.getByRole("button",{name:/检查窗口/});
  list.getByText("进行中");
  list.getByText("受阻");
  expect(screen.queryByText("验证同步")).toBeNull();
  fireEvent.click(screen.getByRole("button",{name:/筛选事项/}));
  expect(screen.queryByRole("option",{name:/等待反馈|待处理回信/})).toBeNull();
  fireEvent.click(screen.getByRole("option",{name:"已取消 1"}));
  fireEvent.click(list.getByRole("button",{name:/验证同步/}));
  within(screen.getByRole("region",{name:"事项详情"})).getByText("已取消");
  fireEvent.click(screen.getByRole("button",{name:"重新打开事项"}));
  fireEvent.click(screen.getByRole("button",{name:"保存"}));
  await waitFor(()=>expect(api.taskWrite).toHaveBeenCalledWith("item_update",
    {task_id:"task",item_id:"one",revision:4,status:"active"},expect.any(String)));
});

it("renames the inspected item using only the title and its original revision", async () => {
  const ui = render(<TaskFlow task={task} navigate={vi.fn()} initialItem="one" />);
  fireEvent.click(screen.getByRole("button",{name:"更新事项"}));
  const form = within(screen.getByRole("dialog",{name:"更新事项"}));
  const submit = form.getByRole("button",{name:"保存"});
  expect(submit).toHaveProperty("disabled",true);
  fireEvent.change(form.getByRole("textbox",{name:"事项标题"}), {target:{value:"  复测同步  "}});
  ui.rerender(<TaskFlow task={{...task,items:[{...item,revision:5}]}} navigate={vi.fn()}/>);
  fireEvent.click(submit);
  await waitFor(()=>expect(api.taskWrite).toHaveBeenCalledWith("item_update",
    {task_id:"task",item_id:"one",revision:4,title:"复测同步"},expect.any(String)));
});

it("cancels an item without a reason", async () => {
  render(<TaskFlow task={task} navigate={vi.fn()} initialItem="one" />);
  fireEvent.click(screen.getByRole("button",{name:"更新事项"}));
  const dialog = within(screen.getByRole("dialog"));
  fireEvent.click(dialog.getByRole("button",{name:/事项状态/}));
  fireEvent.click(screen.getByRole("option",{name:"已取消"}));
  const submit=dialog.getByRole("button",{name:"保存"});
  expect(dialog.getAllByRole("textbox")).toHaveLength(1);
  expect(submit).toHaveProperty("disabled",false);
  fireEvent.click(submit);
  await waitFor(()=>expect(api.taskWrite).toHaveBeenCalledWith("item_update",
    {task_id:"task",item_id:"one",revision:4,status:"cancelled"},expect.any(String)));
});

it("shows late replies in their own round and never offers to resend uncertain work",()=>{
  const d = {id:"a",round:1,item_id:"one",sender_session_id:"source",target_session_id:"target",active:false,
    created_at:"2026-12-21",delivery:"delivered" as const,feedback:"ended" as const};
  render(<TaskFlow task={{...task,dispatches:[{...d,replies:[{message_id:"r",late:true,body:"旧轮次",created_at:"2026-12-21"}]},
    {...d,id:"b",round:2,feedback:"none",delivery:"uncertain",active:true}]}} initialItem="one" navigate={vi.fn()}/>);
  const prior=screen.getByText("第 1 轮").closest("li")!;
  fireEvent.click(within(prior).getByRole("button", {name: /第 1 轮.*执行详情/, expanded:false}));
  expect(within(prior).getByText(/迟到回复/)).toBeTruthy();
  expect(screen.getByText("第 2 轮").closest("li")?.textContent).not.toContain("旧轮次");
  screen.getByText(/送达情况不明/);
  expect(screen.queryByRole("button",{name:/重发/})).toBeNull();
});

it("follows automatic allocation, acceptance and exceptions until a reply or terminal state takes priority", () => {
  const navigate = vi.fn();
  const view = (changes: Partial<Dispatch>, status: FlowItem["status"] = changes.accepted_at ? "active" : "pending", resumed_after_help = false) => {
    const round: Dispatch = {
      id: "order", round: 1, item_id: "one", sender_session_id: "lead", target_session_id: "worker",
      created_at, active: true, delivery: "delivered", feedback: "none", accepted_at: null,
      automatic: true, attempt: 1, issue: "", ...changes,
    };
    return <TaskFlow task={{ ...task, lead_session_id:"lead", items:[{...item,status,resumed_after_help}], dispatches: [round] }} initialItem="one" navigate={navigate} />;
  };
  const ui = render(view({ target_session_id: "", delivery: "queued" }));
  const log = within(screen.getByText("第 1 轮").closest("li")!);
  const toggle = log.getByRole("button",{name:/第 1 轮，自动分配中/, expanded:false});
  fireEvent.click(toggle);
  log.getByText(/自动分配中.*第 1 次尝试/);
  ui.rerender(view({ target_session_id: "", delivery: "queued", issue: "模型限流" }));
  log.getByRole("button", {name:/第 1 轮，等待恢复/, expanded:true});
  log.getByText("模型限流 · 恢复后自动分配");
  ui.rerender(view({ accepted_at: created_at, issue: "模型限流" }));
  log.getByText("异常 · 模型限流");
  expect(log.queryByText(/恢复后自动分配/)).toBeNull();
  ui.rerender(view({ target_session_id: "", delivery: "queued" }));
  expect(log.queryByRole("button", { name: "核实原会话" })).toBeNull();
  expect(log.queryByText(/继续等待|目标 ·/)).toBeNull();

  ui.rerender(view({}));
  log.getByText(/已投递.*待接单.*自动派工/);
  expect(log.queryByText(/改派前/)).toBeNull();
  fireEvent.click(log.getByRole("button", { name: "核实原会话" }));
  expect(navigate).toHaveBeenCalledWith({ view: "session", sessionId: "worker" });

  const accepted = { accepted_at: "2026-12-21T10:30:00Z", attempt: 2 as const, issue: "执行会话离线" };
  ui.rerender(view({ accepted_at: accepted.accepted_at }));
  log.getByRole("button", { name: /第 1 轮，已接单/, expanded: true });
  expect(log.queryByText(/改派前/)).toBeNull();
  ui.rerender(view(accepted));
  log.getByText(/已接单.*第 2 次尝试/);
  log.getByText("异常 · 执行会话离线");
  expect(log.queryByText(/继续等待/)).toBeNull();
  expect(log.getByRole("button", {name:/第 1 轮，已接单/, expanded:true})).toBe(toggle);
  fireEvent.click(log.getByRole("button", { name: "投递记录", expanded: false }));
  expect(log.getByText("接单").querySelector("time")?.dateTime).toBe(accepted.accepted_at);

  const reply = { message_id: "ordinary", body: "【送验】仅为示例", late: false, created_at };
  ui.rerender(view({ ...accepted, feedback: "replied", replies: [{...reply, feedback:"blocked"}] }, "active", true));
  log.getByRole("button", {name:/第 1 轮，进行中/, expanded:true});
  log.getByText("异常 · 执行会话离线");
  ui.rerender(view({ ...accepted, feedback: "replied", replies: [reply] }));
  log.getByText(reply.body);
  log.getByRole("button", {name:/第 1 轮，已回复/, expanded:true});
  expect(screen.queryByText(/由负责会话验收/)).toBeNull();
  ui.rerender(view({ ...accepted, feedback: "replied", replies: [
    reply, { ...reply, message_id: "submission", feedback: "review", body: "验证通过" },
  ] }, "review"));
  log.getByRole("button", {name:/第 1 轮，待验收/, expanded:true});
  log.getByText(/已投递 · 已回复/);
  expect(log.queryByText(/改派前/)).toBeNull();
  screen.getByText(/由负责会话验收/);
  fireEvent.click(screen.getByRole("button", {name:"前往负责会话"}));
  expect(navigate).toHaveBeenLastCalledWith({view:"session",sessionId:"lead"});
  expect(screen.queryByRole("button",{name:/完成自办事项|更新事项/})).toBeNull();
  expect(log.queryByText(/待接单|已接单|执行会话离线/)).toBeNull();
  ui.rerender(view({ delivery: "failed", issue: "没有可用会话", target_session_id: null }));
  log.getByRole("button", {name:/第 1 轮，投递失败/});
  log.getByText("异常 · 没有可用会话");
  expect(log.queryByText(/自动分配中/)).toBeNull();
  ui.rerender(view({ delivery: "failed", proof: "执行端未写入原信" }));
  log.getByText("执行端未写入原信");
  ui.rerender(view({ delivery: "uncertain", proof: "peer_conflict" }));
  log.getByText(/远程设备的投递记录不一致/);
  expect(log.queryByText("peer_conflict")).toBeNull();
  ui.rerender(view({ ...accepted, delivery: "revoked", active: false, target_session_id: null }));
  log.getByRole("button", {name:/第 1 轮，已撤销/});
  expect(log.queryByText(/自动分配中|已接单|执行会话离线/)).toBeNull();
});

it("requires a verified stop even for a delivered round with feedback", () => {
  const delivered = { id: "old", round: 1, item_id: "one", sender_session_id: "source", target_session_id: "target",
    active: false, created_at: "2026-12-21", delivery: "delivered" as const, feedback: "replied" as const };
  const done: Overview = { ...task, items: [{ ...item, status: "completed" }], dispatches: [delivered] };
  const ui = render(<TaskFlow task={done} navigate={vi.fn()} />);
  expect(screen.queryByRole("button", { name: "交付任务" })).toBeNull();
  ui.rerender(<TaskFlow task={{ ...done, dispatches: [{ ...delivered, stop_verified: true, verified_stop: "已核对原终端" }] }} navigate={vi.fn()} />);
  expect(screen.getByRole("button", { name: "交付任务" })).toBeTruthy();
});

it("surfaces an invalidated delivered round until its stop is verified", () => {
  const round = { id: "old", round: 3, item_id: "one", sender_session_id: "source", target_session_id: "target",
    active: false, created_at: "2026-12-21", delivery: "delivered" as const, feedback: "superseded" as const };
  const done: Overview = { ...task, items: [{ ...item, status: "completed" }] };
  const view = (stop_verified: boolean) =>
    <TaskFlow task={{ ...done, dispatches: [{ ...round, stop_verified }] }} navigate={vi.fn()} />;
  const ui = render(view(false));
  expect(screen.queryByRole("button", { name: "交付任务" })).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: /须核实原执行已停止 · 验证同步 · 第 3 轮/ }));
  const dialog = within(screen.getByRole("region", { name: "事项详情" }).parentElement!);
  expect(dialog.getByText("已投递 · 已失效 · 须核实原执行已停止")).toBeTruthy();
  expect(dialog.getByText("改派前请核实原执行已停止。")).toBeTruthy();
  expect(dialog.queryByText("历史轮次")).toBeNull();
  ui.rerender(view(true));
  expect(dialog.getByText("已投递 · 已失效 · 已核实停止")).toBeTruthy();
  expect(screen.queryByText(/须核实原执行已停止/)).toBeNull();
  expect(screen.getByRole("button", { name: "交付任务" })).toBeTruthy();
});

it("does not offer task edits when management is disallowed",()=>{
  render(<TaskFlow task={{...task,can_manage:false}} initialItem="one" navigate={vi.fn()}/>);
  within(screen.getByRole("region",{name:"事项详情"})).getByText("验证同步");
  expect(screen.queryByRole("button",{name:/完成自办事项|更新事项|新建事项/})).toBeNull();
});

const created_at = "2026-12-20T17:51:51Z";
const invalidated = {
  id: "old", round: 1, item_id: "one", sender_session_id: "source", target_session_id: "target",
  active: false, created_at, delivery: "delivered" as const, feedback: "superseded" as const, stop_verified: true,
};
const multiRound: Overview = {
  ...task, lead_session_id: "source", dispatches: [
    { ...invalidated, id: "new", round: 2, active: true, feedback: "none", stop_verified: false }, invalidated,
  ],
};

it("shows lifecycle events with the transfer destination", () => {
  const history: Overview = { ...task, activities: [
    {id:2,kind:"task_transfer",actor:"from",lead_session_id:"to",created_at},
    {id:1,kind:"task_create",actor:null,created_at}
  ]};
  render(<TaskFlow task={history} navigate={vi.fn()} />);
  fireEvent.click(screen.getByRole("button", {name:"活动记录"}));
  const rows = within(screen.getByRole("dialog")).getAllByRole("listitem");
  expect(rows[0].textContent).toMatch(/变更负责会话.*from.*to/);
  expect(rows[1].textContent).toMatch(/创建任务.*用户/);
});

it("opens the selected historical round without fetching private mail", () => {
  const navigate = vi.fn();
  const mailbox = vi.spyOn(api, "mailboxList").mockRejectedValue(new Error("unexpected mailbox read"));
  render(<TaskFlow task={multiRound} navigate={navigate} initialItem="one" initialDispatch="old" />);
  const round = screen.getByText("第 1 轮").closest("li")!;
  expect(document.activeElement).toBe(round);
  within(round).getByRole("button",{name:/第 1 轮，已失效/,expanded:true});
  screen.getByRole("button",{name:/第 2 轮.*执行详情/,expanded:false});
  expect(mailbox).not.toHaveBeenCalled();
  expect(api.taskWrite).not.toHaveBeenCalled();
});

it("opens a linked round inside a collapsed section and respects manual collapse on refresh", async () => {
  const view = (dispatchId?: string) => <TaskFlow task={{...multiRound}} navigate={vi.fn()}
    initialItem="one" initialDispatch={dispatchId} />;
  const ui = render(view());
  const section = screen.getByRole("region", { name: "执行轮次" });
  fireEvent.click(within(section).getByRole("button", { name: /执行轮次/, expanded: true }));
  ui.rerender(view("old"));
  const row = within(section).getByRole("button", {name:/第 1 轮.*执行详情/, expanded:true});
  await waitFor(() => expect(document.activeElement).toBe(row.closest("li")));
  fireEvent.click(row);
  ui.rerender(view("old"));
  expect(row.getAttribute("aria-expanded")).toBe("false");
});

it("creates an item with the title alone", async () => {
  render(<TaskFlow task={task} navigate={vi.fn()} />);
  fireEvent.click(screen.getByRole("button", {name:"新建事项"}));
  const form = within(screen.getByRole("dialog", {name:"新建事项"}));
  expect(form.getAllByRole("textbox")).toHaveLength(1);
  fireEvent.change(form.getByLabelText("事项标题"), {target:{value:"重连"}});
  fireEvent.click(form.getByRole("button", {name:"保存"}));
  await waitFor(() => expect(api.taskWrite).toHaveBeenCalledWith(
    "item_create", {task_id:"task",title:"重连"}, expect.any(String)));
});

it.each([null, "unlinked-project"])("opens a manually selected local session outside the task's projects (%s)", project_id => {
  const navigate = vi.fn();
  const round: Dispatch = { ...invalidated, project_id, target_session_id: "12345678-explicit" };
  render(<TaskFlow task={{ ...task, dispatches: [round] }} initialItem="one" navigate={navigate} />);
  const history = within(screen.getByText("第 1 轮").closest("li")!);
  expect(history.getByText("本工作区").parentElement?.textContent).toContain("本工作区 · 12345678");
  fireEvent.click(history.getByRole("button", { name: "核实原会话" }));
  expect(navigate).toHaveBeenCalledWith({ view: "session", sessionId: round.target_session_id });
});

it("identifies remote executors in task records without offering local navigation or dispatch", () => {
  const address = "peer:desk:12345678-remote";
  const round = { ...invalidated, feedback: "ended" as const, approved:true, target_session_id: address, project_id: "peer:desk:p" };
  const remote = { ...task, projects: [{id: round.project_id, name: "构建", workspace: "工作站"}],
    dispatches: [round] };
  render(<TaskFlow task={remote} initialItem="one" navigate={vi.fn()} />);
  const history = within(screen.getByText("第 1 轮").closest("li")!);
  history.getByText("验收通过");
  expect(history.queryByText(/已投递|已核实停止|历史轮次/)).toBeNull();
  expect(history.getByText(/远程会话 · 12345678/).title).toBe(address);
  expect(history.getByRole("img", { name: "来自 工作站" })).toBeTruthy();
  expect(screen.queryByRole("button", { name: /核实原会话|指派|派工/ })).toBeNull();
});

it("expands a short multiline reply only when clipped, and resets for the next reply", () => {
  vi.spyOn(HTMLElement.prototype, "scrollHeight", "get").mockImplementation(function(this: HTMLElement) {
    return this.classList.contains("task-reply-preview") && this.textContent?.includes("\n") ? 120 : 0;
  });
  const view = (message_id: string, body: string) => {
    const round: Dispatch = {
      id: "order", round: 1, item_id: "one", sender_session_id: "lead", target_session_id: "worker",
      active: true, created_at, delivery: "delivered", feedback: "replied",
      replies: [{ message_id, body, created_at, late: false }],
    };
    return <TaskFlow task={{ ...task, dispatches: [round] }} initialItem="one" navigate={vi.fn()} />;
  };
  const ui = render(view("a", "一\n二\n三\n四\n五\n六"));
  fireEvent.click(screen.getByRole("button", { name: "展开完整回信", expanded: false }));
  expect(screen.getByRole("button", { name: "收起回信", expanded: true })).toBeTruthy();
  ui.rerender(view("b", "已核实"));
  const panel = within(screen.getByRole("region", {name:"事项详情"}));
  expect(panel.getAllByText("已核实")).toHaveLength(1);
  panel.getByText("回信");
  expect(screen.queryByRole("button", { name: /展开完整回信|收起回信/ })).toBeNull();
});

it("reopens the same delivery and schedules a one-off follow-up for its lead without reopening on read", async () => {
  const delivered: Overview = { ...task, lead_session_id: "owner", status: "completed", conclusion: "已交付首版",
    items: [{ ...item, status: "completed" }], follow_ups: [{ id:"pending", name:"复查已有安排", next_at:2000000000 }] };
  vi.spyOn(api, "saveSessionSchedule").mockResolvedValue(undefined);
  vi.spyOn(api, "listSessionSchedules").mockResolvedValue([{
    id:"pending", definition:{name:"复查已有安排",description:"复查首版",task_id:"task",frequency:{kind:"once",at:2000000000}},
    next_at:2000000000,last_at:null,last_result:null,finished:false,
  }]);
  const view = render(<TaskFlow task={delivered} navigate={vi.fn()} />);
  fireEvent.click(screen.getByText("复查已有安排"));
  const editing = within(await screen.findByRole("dialog", {name:"编辑指令"}));
  expect(editing.getByLabelText("提示词")).toHaveProperty("value","复查首版");
  fireEvent.click(editing.getByRole("button",{name:"取消"}));
  fireEvent.click(screen.getByRole("button", {name:"安排跟进"}));
  const dialog = within(screen.getByRole("dialog", {name:"安排任务跟进"}));
  fireEvent.change(dialog.getByLabelText("提示词"), {target:{value:"检查反馈"}});
  fireEvent.click(dialog.getByRole("button", {name:"安排跟进"}));
  await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  expect(api.saveSessionSchedule).toHaveBeenCalledWith("owner", null, expect.objectContaining({
    task_id:"task", description:"检查反馈", frequency:{kind:"once",at:expect.any(Number)},
  }));
  expect(api.taskWrite).not.toHaveBeenCalled();
  fireEvent.click(screen.getByRole("button", { name:"重新打开任务" }));
  await waitFor(() => expect(api.taskWrite).toHaveBeenCalledWith("task_update",
    {task_id:"task",version:2,status:"active"}, expect.any(String)));
  view.rerender(<TaskFlow task={{...delivered,status:"active"}} navigate={vi.fn()} />);
  screen.getByText("上次交付结论");
  screen.getByRole("button", {name:"新建事项"});
});
