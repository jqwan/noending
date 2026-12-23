import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import MobileApp from "./MobileApp";
import { MobileError, type MobileApi, type Session, type Status, type HistoryPage } from "./contracts";
const authorized: Status = { authorized: true, pairing_state: "approved", device_name: "测试手机" };
const denied: Status = { authorized: false, pairing_state: "none", device_name: "测试手机" };
const session: Session = { id: "a", title: "原会话 A", agent: "codex", project_id: null, archived_at: null,
  last_activity_at: null, activity: { state: "working", revision: 1, unread: false }, live: true, can_resume: true };
const message = (ordinal: number, content: string) => ({ id: "m" + ordinal, ordinal, content, role: "assistant", ts: null });
const page = (messages: HistoryPage["messages"], gen = 1, tail = messages[messages.length - 1]?.ordinal ?? 0, older: number | null = null): HistoryPage =>
  ({ messages, generation: gen, total: tail, tail_ordinal: tail, remaining: 0, next_before_ordinal: older });
function mock(initial = authorized) {
  let status = initial;
  const api: MobileApi = {
    status: vi.fn(async () => status),
    discover: vi.fn(async () => ({ service: "noending", version: 1 })),
    requestAccess: vi.fn(async () => status = { ...denied, pairing_state: "pending" as const }),
    agents: vi.fn(async () => [{ id: "agent", name: "测试智能体", project_id: null }]),
    sessions: vi.fn(async () => [session]), session: vi.fn(async () => session),
    history: vi.fn(async (_id, params) => params?.after_ordinal == null ? page([message(1, "历史消息甲")]) : page([], 1, 1)),
    mailbox: vi.fn(async () => ({ items: [], unread: 0, next_cursor: null })),
    send: vi.fn(async () => ({ message_id: "mail", created_at: "2026-01-01" })),
    sendMessage: vi.fn(async () => ({ session_id: "a" })),
    resume: vi.fn(async () => ({ session_id: "a", already_live: false })),
    receipt: vi.fn(async () => { throw new MobileError("未找到请求", 404); }),
    projects: vi.fn(async () => [{ id: "p", name: "测试项目" }]),
    project: vi.fn(async () => ({ id: "p", name: "测试项目" })),
    tasks: vi.fn(async () => [{ id: "t", title: "测试任务", description: "任务说明" }]),
    task: vi.fn(async () => ({ id: "t", title: "测试任务", description: "任务说明", items: [{ id: "item", title: "测试事项", description: "事项说明", status: "completed" as const, conclusion: "验证通过" }] })),
  };
  return { api, setStatus: (next: Status) => { status = next; } };
}
afterEach(() => { cleanup(); localStorage.clear(); vi.restoreAllMocks(); });
const online = () => act(() => window.dispatchEvent(new Event("online")));
const offline = () => act(() => window.dispatchEvent(new Event("offline")));
async function openSession() { fireEvent.click(await screen.findByRole("button", { name: /原会话 A/ })); await screen.findByText("历史消息甲"); }

it("does not read business data before pairing; waits for desktop approval and clears visible data and pending metadata after revocation", async () => {
  const { api, setStatus } = mock(denied);
  render(<MobileApp api={api} />);
  await screen.findByRole("heading", { name: "连接工作区" });
  expect(api.sessions).not.toHaveBeenCalled();
  expect(api.requestAccess).not.toHaveBeenCalled();
  fireEvent.click(screen.getByRole("button", { name: "申请访问" }));
  await screen.findByRole("heading", { name: "等待确认" });
  expect(api.requestAccess).toHaveBeenCalledOnce();
  expect(api.sessions).not.toHaveBeenCalled();
  setStatus(authorized); online();
  await openSession();
  localStorage.setItem("noending.mobile.pending.v1", "pending");
  offline();
  expect(screen.getByRole("heading", { name: "暂时无法连接电脑" })).toBeTruthy();
  expect(screen.queryByRole("button", { name: "发送" })).toBeNull();
  setStatus(denied); online();
  await screen.findByRole("heading", { name: "连接工作区" });
  expect(screen.queryByText("历史消息甲")).toBeNull();
  expect(localStorage.getItem("noending.mobile.pending.v1")).toBeNull();
});

it("recovers a lost response using the original receipt, never resends automatically, persists no message body", async () => {
  const { api } = mock();
  vi.mocked(api.sendMessage).mockRejectedValueOnce(new MobileError("断线", 0));
  vi.mocked(api.receipt).mockResolvedValueOnce({ status: "completed", response: { ok: true, data: { message_id: "mail" } } });
  render(<MobileApp api={api} />);
  await openSession();
  fireEvent.change(screen.getByLabelText("消息内容"), { target: { value: "私有中文正文" } });
  fireEvent.click(screen.getByRole("button", { name: "发送" }));
  await waitFor(() => expect(api.sendMessage).toHaveBeenCalledTimes(1));
  const [intent, body] = vi.mocked(api.sendMessage).mock.calls[0];
  expect(body).toBe("私有中文正文");
  expect(intent.target).toBe("a");
  expect(intent.delivery).toBe("queue");
  const serialized = localStorage.getItem("noending.mobile.pending.v1");
  if (serialized) expect(serialized).not.toContain("私有中文正文");
  online();
  await screen.findByText("已提交到终端；请查看会话运行情况。");
  expect(api.receipt).toHaveBeenCalledWith(intent.request_id);
  expect(api.sendMessage).toHaveBeenCalledTimes(1);
  expect(localStorage.getItem("noending.mobile.pending.v1")).toBeNull();
  expect((screen.getByLabelText("消息内容") as HTMLTextAreaElement).value).toBe("");
  fireEvent.click(screen.getByRole("button", { name: "关闭操作提示" }));
  expect(screen.queryByText("已提交到终端；请查看会话运行情况。")).toBeNull();
});

it("catches up across multiple pages after reconnect, deduplicates overlap and replaces rewritten history generation", async () => {
  const { api } = mock();
  render(<MobileApp api={api} />);
  await openSession();
  vi.mocked(api.history).mockImplementation(async (_id, params) => {
    if (params?.after_ordinal === 1) return page([message(2, "补页乙"), message(3, "补页丙")], 1, 4);
    if (params?.after_ordinal === 3) return page([message(3, "补页丙"), message(4, "补页丁")], 1, 4);
    return page([], 1, 4);
  });
  offline(); online();
  await screen.findByText("补页丁");
  expect(screen.getAllByText("补页丙")).toHaveLength(1);
  expect(screen.getByText("历史消息甲")).toBeTruthy();
  expect(api.history).toHaveBeenCalledWith("a", { after_ordinal: 3 });
  vi.mocked(api.history).mockImplementation(async (_id, params) =>
    params?.after_ordinal != null ? page([], 2, 1) : page([message(1, "改写后的历史")], 2));
  online();
  await screen.findByText("改写后的历史");
  expect(screen.queryByText("历史消息甲")).toBeNull();
  expect(screen.queryByText("补页丁")).toBeNull();
});

it("navigates read-only projects/tasks and does not display old session response in a new view", async () => {
  const { api } = mock();
  let finish: (p: HistoryPage) => void = () => {};
  vi.mocked(api.history).mockImplementation(() => new Promise(resolve => { finish = resolve; }));
  render(<MobileApp api={api} />);
  fireEvent.click(await screen.findByRole("button", { name: /原会话 A/ }));
  await waitFor(() => expect(api.history).toHaveBeenCalled());
  fireEvent.click(screen.getByRole("button", { name: "返回" }));
  fireEvent.click(await screen.findByRole("button", { name: "项目" }));
  fireEvent.click(await screen.findByRole("button", { name: /测试项目/ }));
  fireEvent.click(await screen.findByRole("button", { name: /测试任务/ }));
  await screen.findByText("完成结论 · 验证通过");
  await act(async () => finish(page([message(1, "不应串进任务的消息")])));
  expect(screen.queryByText("不应串进任务的消息")).toBeNull();
  expect(screen.queryByRole("button", { name: "发送" })).toBeNull();
});

it("retries only the original intent after a missing receipt and manual confirmation; a second intentional send gets a distinct ID", async () => {
  const { api } = mock();
  vi.mocked(api.sendMessage).mockRejectedValueOnce(new MobileError("响应丢失", 0));
  render(<MobileApp api={api} />);
  await openSession();
  fireEvent.click(screen.getByRole("button", { name: "发送模式：排队发送" }));
  expect(screen.getByRole("button", { name: "发送模式：立即插队" }).getAttribute("aria-pressed")).toBe("true");
  fireEvent.change(screen.getByLabelText("消息内容"), { target: { value: "相同正文" } });
  fireEvent.click(screen.getByRole("button", { name: "发送" }));
  online();
  const retry = await screen.findByRole("button", { name: "重试原请求" });
  expect(api.sendMessage).toHaveBeenCalledTimes(1);
  const original = vi.mocked(api.sendMessage).mock.calls[0];
  expect(original[0].delivery).toBe("steer");
  fireEvent.click(retry);
  await screen.findByText("已提交到终端；请查看会话运行情况。");
  expect(vi.mocked(api.sendMessage).mock.calls[1]).toEqual(original);
  fireEvent.click(screen.getByRole("button", { name: "发送模式：立即插队" }));
  fireEvent.change(screen.getByLabelText("消息内容"), { target: { value: "相同正文" } });
  fireEvent.click(screen.getByRole("button", { name: "发送" }));
  await waitFor(() => expect(api.sendMessage).toHaveBeenCalledTimes(3));
  expect(vi.mocked(api.sendMessage).mock.calls[2][0].request_id).not.toBe(original[0].request_id);
  expect(vi.mocked(api.sendMessage).mock.calls[2][0].delivery).toBe("queue");
});

it("keeps the mail request ID until receipt recovery and renews it for a second letter with the same text", async () => {
  const { api } = mock();
  vi.mocked(api.send).mockRejectedValueOnce(new MobileError("响应丢失", 0));
  render(<MobileApp api={api} />);
  await openSession();
  fireEvent.click(screen.getByRole("button", { name: "信箱" }));
  const compose = async () => {
    fireEvent.click(await screen.findByRole("button", { name: "写信" }));
    fireEvent.change(screen.getByLabelText("信件正文"), { target: { value: "同一封信" } });
    await act(async () => { fireEvent.click(screen.getByRole("button", { name: "发信" })); });
  };
  await compose();
  online();
  const retry = await screen.findByRole("button", { name: "重试原请求" });
  expect(api.send).toHaveBeenCalledTimes(1);
  const calls = vi.mocked(api.send).mock.calls;
  expect(calls[0][0].request_id).toHaveLength(36);
  expect(screen.getByLabelText("信件正文")).toHaveProperty("value", "同一封信");
  await act(async () => { fireEvent.click(retry); });
  await compose();
  await waitFor(() => expect(api.send).toHaveBeenCalledTimes(3));
  await screen.findByRole("button", { name: "写信" });
  expect(calls[1]).toEqual(calls[0]);
  expect(calls[2][0].request_id).not.toBe(calls[0][0].request_id);
});

it("queries pending metadata on reload without persisting or reconstructing a private draft", async () => {
  const { api } = mock();
  localStorage.setItem("noending.mobile.pending.v1", JSON.stringify({
    request_id: "5d1c6754-3f60-4d4c-8581-a3053f941729", kind: "session", action: "send", target: "a",
  }));
  render(<MobileApp api={api} />);
  await screen.findByText("尚未找到该请求的回执，请核对后决定是否重试原请求。");
  expect(api.receipt).toHaveBeenCalledWith("5d1c6754-3f60-4d4c-8581-a3053f941729");
  expect(screen.queryByRole("button", { name: "重试原请求" })).toBeNull();
  expect(api.send).not.toHaveBeenCalled();
  expect(screen.getByRole("button", { name: "结束待确认" })).toBeTruthy();
});

it("dismisses a receipt dialog with system Back before leaving the session, keeping draft and delivery mode", async () => {
  const { api } = mock();
  vi.mocked(api.sendMessage).mockRejectedValueOnce(new MobileError("响应丢失", 0));
  render(<MobileApp api={api} />);
  await openSession();
  const entry = history.state;
  fireEvent.click(screen.getByRole("button", { name: "发送模式：排队发送" }));
  fireEvent.change(screen.getByLabelText("消息内容"), { target: { value: "保留这条草稿" } });
  fireEvent.click(screen.getByRole("button", { name: "发送" }));
  fireEvent.click(await screen.findByRole("button", { name: "结束待确认" }));
  expect(history.state).toEqual({ ...entry, overlay: true });
  expect(screen.getByRole("dialog", { name: "结束待确认操作？" })).toBeTruthy();
  act(() => history.back());
  await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  expect(history.state).toEqual(entry);
  expect(screen.getByRole("textbox", { name: "消息内容" })).toHaveProperty("value", "保留这条草稿");
  expect(screen.getByRole("button", { name: "发送模式：立即插队" })).toHaveProperty("disabled", true);
  expect(screen.getByRole("button", { name: "重试原请求" })).toBeTruthy();
  expect(api.sendMessage).toHaveBeenCalledTimes(1);
  act(() => history.back());
  await screen.findByRole("searchbox");
});

it("pops a connection dialog only once if authorization resolves before browser navigation", async () => {
  const { api } = mock();
  render(<MobileApp api={api} />);
  fireEvent.click(await screen.findByRole("button", { name: "设备与连接" }));
  const back = vi.spyOn(history, "back").mockImplementation(() => {});
  fireEvent.click(screen.getByRole("button", { name: "重新检测" }));
  await screen.findByRole("searchbox");
  expect(api.status).toHaveBeenCalledTimes(2);
  expect(back).toHaveBeenCalledTimes(1);
});

it("labels remote workspace users and sessions separately from local senders without issuing a command", async () => {
  const { api } = mock();
  const base = { kind: "normal" as const, body: "信件", created_at: "2026-01-01", read_at: null, sender_session_id: "peer:pair:remote", revision: 1 };
  vi.mocked(api.mailbox).mockResolvedValue({ unread: 7, next_cursor: null, items: [
    { ...base, id: "schedule", origin: "local", kind: "schedule", sender_session_id: "noending:schedule" },
    { ...base, id: "system", origin: "local", kind: "system", sender_session_id: "noending:system" },
    { ...base, id: "a6c5d2ff-3d61-48d6-bdf1-dd1264fabb70",origin:"remote_user" },
    { ...base, id: "a6c5d2ff-144f-4035-8084-dbaa40cc5b47",origin:"remote_session" },
    { ...base, id: "alert", origin:"local", kind:"system", sender_session_id: "noending:dispatch" },
    { ...base, id: "local", origin:"local", sender_session_id: "local-session" }, { ...base, id: "user", origin:"user", sender_session_id: null },
  ] });
  render(<MobileApp api={api} />);
  await openSession();
  fireEvent.click(screen.getByRole("button", { name: "信箱" }));
  await screen.findByText("远程用户来信");
  const mailbox = within(screen.getByLabelText("来信列表"));
  expect(mailbox.getAllByText("NoEnding")).toHaveLength(2);
  mailbox.getByText("定时指令");
  expect(mailbox.getAllByText("系统通知")).toHaveLength(2);
  const write = vi.fn().mockResolvedValue(undefined);
  const original = Object.getOwnPropertyDescriptor(navigator,"clipboard");
  Object.defineProperty(navigator,"clipboard",{configurable:true,value:{writeText:write}});
  try {
    const buttons = screen.getAllByRole("button",{name:"复制完整来信 ID a6c5d2ff"});
    expect(buttons.map(b=>b.textContent)).toEqual(["a6c5d2ff","a6c5d2ff"]);
    fireEvent.click(buttons[1]); fireEvent.click(buttons[0]);
    await waitFor(()=>expect(screen.getAllByText("已复制")).toHaveLength(2));
    expect(write.mock.calls).toEqual([["a6c5d2ff-144f-4035-8084-dbaa40cc5b47"],["a6c5d2ff-3d61-48d6-bdf1-dd1264fabb70"]]);
  } finally {
    if(original) Object.defineProperty(navigator,"clipboard",original);
    else Reflect.deleteProperty(navigator,"clipboard");
  }
  for (const label of ["远程会话来信", "会话来信", "用户来信", "NoEnding 调度"]) expect(screen.getByText(label)).toBeTruthy();
  expect(api.send).not.toHaveBeenCalled();
  expect(api.sendMessage).not.toHaveBeenCalled();
  expect(api.resume).not.toHaveBeenCalled();
});

it("only resumes on explicit tap and routes contact from an agent profile to its session", async () => {
  const { api } = mock();
  vi.mocked(api.agents).mockResolvedValue([
    { id: "agent", name: "测试智能体", project_id: "agent-project" },
    { id: "agent-2", name: "其他伙伴", project_id: null },
  ]);
  vi.mocked(api.session).mockResolvedValue({ ...session, live: false, activity: null, can_resume: true });
  render(<MobileApp api={api} />);
  await openSession();
  expect(api.resume).not.toHaveBeenCalled();
  fireEvent.click(await screen.findByRole("button", { name: "接续原会话" }));
  await screen.findByText("原会话接续请求已确认。");
  expect(vi.mocked(api.resume).mock.calls[0][0]).toMatchObject({ kind: "session", action: "resume", target: "a" });
  act(() => history.back());
  fireEvent.click(await screen.findByRole("button", { name: "智能体" }));
  await screen.findByRole("button", { name: "其他伙伴" });
  fireEvent.change(screen.getByRole("searchbox", { name: "搜索智能体" }), { target: { value: "测试" } });
  expect(screen.queryByRole("button", { name: "其他伙伴" })).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: /^测试智能体/ }));
  await screen.findByRole("heading", { name: "测试智能体" });
  expect(screen.queryByLabelText("消息内容")).toBeNull();
  expect(api.mailbox).not.toHaveBeenCalled();
  await waitFor(() => expect(api.sessions).toHaveBeenCalledWith("agent-project"));
  expect(api.tasks).not.toHaveBeenCalled();
  await openSession();
  fireEvent.change(screen.getByLabelText("消息内容"), { target: { value: "尚未运行" } });
  expect(screen.getByRole("button", { name: "发送" })).toHaveProperty("disabled", true);
  fireEvent.click(screen.getByRole("button", { name: "信箱" }));
  fireEvent.click(screen.getByRole("button", { name: "写信" }));
  fireEvent.change(screen.getByLabelText("信件正文"), { target: { value: "给当前会话的信" } });
  fireEvent.click(screen.getByRole("button", { name: "发信" }));
  await waitFor(() => expect(api.send).toHaveBeenCalledTimes(1));
  expect(vi.mocked(api.send).mock.calls[0][0]).toMatchObject({ kind: "session", action: "send", target: "a" });
  await waitFor(() => expect(api.mailbox).toHaveBeenCalledWith("a"));
  expect(api.sendMessage).not.toHaveBeenCalled();
});

it("restores list search and scroll on Back, with no private route data in the URL or history state", async () => {
  const { api } = mock();
  const href = location.href;
  vi.mocked(api.sessions).mockResolvedValue([
    { ...session, id: "private-session-id", title: "查阅方案原件" },
    { ...session, id: "other", title: "其他事项" },
  ]);
  render(<MobileApp api={api} />);
  await screen.findByRole("button", { name: /其他事项/ });
  fireEvent.change(screen.getByRole("searchbox", { name: "搜索会话" }), { target: { value: "方案" } });
  expect(screen.queryByRole("button", { name: /其他事项/ })).toBeNull();
  const list = screen.getByRole("main");
  list.scrollTop = 360;
  fireEvent.click(screen.getByRole("button", { name: /查阅方案原件/ }));
  await screen.findByText("历史消息甲");
  expect(screen.queryByRole("navigation")).toBeNull();
  expect(location.href).toBe(href);
  expect(history.state).toEqual({ mobileNavigation: expect.stringMatching(/^[0-9-]+$/), index: 1 });
  act(() => history.back());
  await screen.findByRole("button", { name: /查阅方案原件/ });
  expect(screen.getByRole("searchbox")).toHaveProperty("value", "方案");
  expect(screen.getByRole("main").scrollTop).toBe(360);
  act(() => history.forward());
  await screen.findByText("历史消息甲");
  expect(api.session).toHaveBeenLastCalledWith("private-session-id");
});

it("retains older history and independent drafts across tabs, then catches up without reloading the first page", async () => {
  const { api } = mock();
  vi.mocked(api.history).mockImplementation(async (_id, params) => {
    if (params?.before_ordinal === 2) return page([message(1, "更早的记录")], 1, 2);
    if (params?.after_ordinal === 2) return page([message(3, "新记录")], 1, 3);
    return page([message(2, "历史消息甲")], 1, 2, 2);
  });
  render(<MobileApp api={api} />);
  await openSession();
  fireEvent.click(screen.getByRole("button", { name: "更早的消息" }));
  await screen.findByText("更早的记录");
  const scroller = screen.getByLabelText("会话历史");
  Object.defineProperty(scroller, "scrollHeight", { value: 1200 });
  scroller.scrollTop = 241;
  fireEvent.change(screen.getByLabelText("消息内容"), { target: { value: "终端草稿" } });
  fireEvent.click(screen.getByRole("button", { name: "信箱" }));
  fireEvent.click(screen.getByRole("button", { name: "写信" }));
  expect(screen.queryByRole("button", { name: "发送" })).toBeNull();
  fireEvent.change(screen.getByLabelText("信件正文"), { target: { value: "信件草稿" } });
  online();
  fireEvent.click(await screen.findByRole("button", { name: "历史消息" }));
  await screen.findByText("新记录");
  expect(screen.getByText("更早的记录")).toBeTruthy();
  expect(screen.getByLabelText("会话历史").scrollTop).toBe(241);
  expect(screen.getByRole("textbox", { name: "消息内容" })).toHaveProperty("value", "终端草稿");
  expect(vi.mocked(api.history).mock.calls.filter(call => !call[1])).toHaveLength(1);
  fireEvent.click(screen.getByRole("button", { name: "信箱" }));
  await screen.findByText("暂无来信");
  expect(screen.getByRole("textbox", { name: "信件正文" })).toHaveProperty("value", "信件草稿");
  expect(api.send).not.toHaveBeenCalled();
  expect(api.sendMessage).not.toHaveBeenCalled();
});

it("invalidates old browser entries, query and drafts on revocation and a new authorization", async () => {
  const { api, setStatus } = mock();
  render(<MobileApp api={api} />);
  const search = await screen.findByRole("searchbox");
  fireEvent.change(search, { target: { value: "原会话" } });
  await openSession();
  const previous = history.state;
  fireEvent.change(screen.getByLabelText("消息内容"), { target: { value: "原始草稿" } });
  act(() => history.back());
  fireEvent.click(await screen.findByRole("button", { name: "设备与连接" }));
  setStatus(denied); online();
  await screen.findByRole("heading", { name: "连接工作区" });
  setStatus(authorized); online();
  expect(await screen.findByRole("searchbox")).toHaveProperty("value", "");
  expect(history.state.mobileNavigation).not.toBe(previous.mobileNavigation);
  act(() => {
    history.replaceState(previous, "");
    window.dispatchEvent(new PopStateEvent("popstate", { state: previous }));
  });
  expect(history.state.index).toBe(0);
  expect(screen.queryByText("历史消息甲")).toBeNull();
  await openSession();
  expect(screen.getByRole("textbox", { name: "消息内容" })).toHaveProperty("value", "");
  setStatus({ ...authorized, device_name: "另一台设备" });
  act(() => window.dispatchEvent(new Event("pageshow")));
  await screen.findByRole("searchbox");
  expect(screen.queryByText("历史消息甲")).toBeNull();
  expect(api.sendMessage).not.toHaveBeenCalled();
});

it("never mistakes a previous server without a verified node for a different account", async () => {
  const { api, setStatus } = mock({ ...denied, device_name: null });
  render(<MobileApp api={api} />);
  await screen.findByText(/更新 NoEnding/);
  expect(screen.queryByRole("button", { name: "申请访问" })).toBeNull();
  setStatus({ ...denied, pairing_state: "disabled" }); online();
  await screen.findByText(/允许同账号设备直连/);
  setStatus({ ...denied, pairing_state: "denied" }); online();
  await screen.findByRole("heading", { name: "访问受限" });
  expect(screen.queryByRole("button", { name: "申请访问" })).toBeNull();
  expect(api.requestAccess).not.toHaveBeenCalled();
  expect(api.sessions).not.toHaveBeenCalled();
});

it("resumes immediately after page restore and ignores a stale authorization from a suspended request", async () => {
  const { api } = mock();
  let finish!: (status: Status) => void;
  vi.mocked(api.status).mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }));
  render(<MobileApp api={api} />);
  const signal = vi.mocked(api.status).mock.calls[0][0];
  act(() => window.dispatchEvent(new Event("pagehide")));
  expect(signal?.aborted).toBe(true);
  act(() => window.dispatchEvent(new Event("pageshow")));
  await openSession();
  fireEvent.change(screen.getByLabelText("消息内容"), { target: { value: "切网前的草稿" } });
  await act(async () => finish(denied));
  offline();
  online();
  expect(await screen.findByLabelText("消息内容")).toHaveProperty("value", "切网前的草稿");
  expect(api.sendMessage).not.toHaveBeenCalled();
});

it("retries a gateway outage automatically and stops polling while suspended", async () => {
  const { api } = mock();
  vi.mocked(api.status).mockRejectedValueOnce(new MobileError("gateway", 502));
  vi.useFakeTimers();
  try {
    await act(async () => { render(<MobileApp api={api} />); });
    expect(screen.getByText(/已连接到电脑的私网入口/)).toBeTruthy();
    expect(api.sessions).not.toHaveBeenCalled();
    await act(async () => vi.advanceTimersByTimeAsync(1000).then(() => {}));
    expect(screen.getByText("原会话 A")).toBeTruthy();
    act(() => window.dispatchEvent(new Event("pagehide")));
    await act(async () => vi.advanceTimersByTimeAsync(30000).then(() => {}));
    expect(api.status).toHaveBeenCalledTimes(2);
    expect(api.requestAccess).not.toHaveBeenCalled();
  } finally { vi.useRealTimers(); }
});

it.each([false, true, undefined])("flags a superseded delivery before opening the mobile log (stop_verified=%s)", async stop_verified => {
  const { api } = mock();
  vi.mocked(api.task).mockResolvedValue({
    id: "t", title: "联测", description: "", items: [{ id: "i", title: "验证同步", description: "" }],
    dispatches: [{ id: "old", item_id: "i", round: 2, target_session_id: "target", active: false,
      delivery: "delivered", feedback: "superseded", stop_verified }],
  });
  render(<MobileApp api={api} />);
  fireEvent.click(await screen.findByRole("button", { name: "任务" }));
  fireEvent.click(await screen.findByRole("button", { name: /测试任务/ }));
  const log = await screen.findByText("成果与调度");
  const notice = screen.queryByText(/请核实原执行已停止后再改派/);
  expect(Boolean(notice)).toBe(!stop_verified);
  expect(notice?.closest("details")).toBeFalsy();
  fireEvent.click(log);
  const state = stop_verified ? "已核实停止" : "须核实原执行已停止";
  expect(screen.getByText("第 2 轮 · 已投递 · 已失效 · " + state + " · target")).toBeTruthy();
});

it("combines task search with attention filters and matches the lead", async () => {
  const { api } = mock();
  vi.mocked(api.tasks).mockResolvedValue([
    { id: "one", title: "检查布局", description: "跨端验证", lead_session_id: "s", owner_name: "Mora · s" },
    { id: "two", title: "检查同步", description: "同步验证", counts: { total: 1, completed: 0, blocked: 1, review: 0 } },
  ]);
  render(<MobileApp api={api} />);
  fireEvent.click(await screen.findByRole("button", {name:"任务"}));
  const search = await screen.findByRole("searchbox", {name:"搜索任务"});
  await screen.findByText("检查同步");
  fireEvent.change(search, { target: { value:"mora" } });
  screen.getByText("检查布局");
  expect(screen.queryByText("检查同步")).toBeNull();
  fireEvent.click(screen.getByRole("button", {name:"需关注"}));
  screen.getByText("没有符合条件的任务");
  fireEvent.change(search, { target: { value:"验证" } });
  screen.getByText("检查同步");
  expect(screen.queryByText("检查布局")).toBeNull();
});

it("opens the current lead directly from a mobile task", async () => {
  const { api } = mock();
  vi.mocked(api.task).mockResolvedValue({
    id: "t", title: "联测", description: "", status: "active", items: [],
    owner_name: "Mora · a", lead_session_id: "a",
  });
  render(<MobileApp api={api} />);
  fireEvent.click(await screen.findByRole("button", { name: "任务" }));
  fireEvent.click(await screen.findByRole("button", { name: /测试任务/ }));
  fireEvent.click(await screen.findByRole("button", { name: "负责会话 · Mora · a" }));
  await waitFor(() => expect(api.session).toHaveBeenCalledWith("a"));
});

it("filters task items and shows the verdict for each round", async () => {
  const { api } = mock();
  vi.mocked(api.task).mockResolvedValue({
    id: "t", title: "联测", description: "", status: "active",
    counts: { total: 3, cancelled: 1, blocked: 1, review: 1, completed: 0 },
    items: [
      { id: "i", title: "验证跨端", description: "", status: "active", blocked: true },
      { id: "j", title: "接口", description: "", status: "review" },
      { id: "k", title: "旧版接口", description: "", status: "cancelled", conclusion:"已合并" },
    ],
    dispatches: [{id:"old", item_id:"j", round:1, active:false, target_session_id:"worker",
      delivery:"delivered", feedback:"ended", stop_verified:true, approved:false}],
  });
  render(<MobileApp api={api} />);
  fireEvent.click(await screen.findByRole("button", {name: "任务"}));
  fireEvent.click(await screen.findByRole("button", {name: /测试任务/}));
  await screen.findByText("进行中 · 受阻");
  expect(screen.queryByText("旧版接口")).toBeNull();
  fireEvent.click(screen.getByRole("button", {name: "受阻 1"}));
  screen.getByText("验证跨端");
  expect(screen.queryByText("接口")).toBeNull();
  fireEvent.click(screen.getByRole("button", {name: "待验收 1"}));
  fireEvent.click(screen.getByText("成果与调度"));
  screen.getByText(/第 1 轮.*退回修改/);
  fireEvent.click(screen.getByRole("button", {name: "已取消 1"}));
  screen.getByText("取消原因 · 已合并");
});

it("keeps answered orders in mobile history and counts only outstanding mail", async () => {
  const { api } = mock();
  const mail = { kind: "normal" as const, body: "正文", created_at: "2026-12-21", read_at: null, sender_session_id: "s", revision: 1, origin: "local" as const };
  vi.mocked(api.mailbox).mockResolvedValue({ unread: 1, total: 2, next_cursor: null, items: [
    { ...mail, id: "original", kind:"instruction", dispatch_id: "round", dispatch_answered: true }, { ...mail, id: "other" },
  ] });
  render(<MobileApp api={api} />);
  await openSession();
  fireEvent.click(screen.getByRole("button", { name: "信箱" }));
  await screen.findByText("已反馈");
  expect(screen.getByText("1 封待查阅")).toBeTruthy();
  expect(screen.getAllByText("未查阅")).toHaveLength(1);
  expect(screen.queryByText("已查阅")).toBeNull();
});

it("shows actionable replies on mobile without counting ordinary waiting rounds or exposing write actions", async () => {
  const { api } = mock();
  const counts = { total: 2, completed: 0, blocked: 0, review: 0 };
  const target = { id: "t", title: "联测反馈", description: "", counts: { ...counts, replies: 1 } };
  vi.mocked(api.tasks).mockResolvedValue([target, { id: "s", title: "等待执行", description: "", counts }]);
  const round = { id:"a", item_id:"one", round:1, target_session_id:"target", active:true, delivery:"delivered" as const };
  vi.mocked(api.task).mockResolvedValue({
    ...target,
    items: [{id:"one",title:"有新反馈的事项",description:""}, {id:"two",title:"等待中事项",description:""}],
    dispatches: [{...round, target_session_id:"peer:abcd1234-xyz:98765432-xyz", feedback:"replied"}, {...round, id:"b", item_id:"two", feedback:"none", accepted_at:"2026-12-21T10:30:00Z"}],
  });
  render(<MobileApp api={api} />);
  fireEvent.click(await screen.findByRole("button", {name:"任务"}));
  await screen.findByText("等待执行");
  fireEvent.click(screen.getByRole("button", {name:"需关注"}));
  expect(screen.queryByText("等待执行")).toBeNull();
  fireEvent.click(screen.getByRole("button", { name:/联测反馈/ }));
  const waiting = await screen.findByText("等待中事项");
  const record = within(waiting.closest("article")!);
  fireEvent.click(record.getByText("成果与调度"));
  record.getByText(/已投递 · 已接单 · target/);
  fireEvent.click(screen.getByRole("button", { name:"需关注 1" }));
  expect(screen.queryByText("等待中事项")).toBeNull();
  expect(screen.getByText("有新反馈的事项")).toBeTruthy();
  fireEvent.click(screen.getByText("成果与调度"));
  expect(screen.getByText(/远程设备 abcd1234 · 会话 98765432/).title).toBe("peer:abcd1234-xyz:98765432-xyz");
  expect(screen.queryByRole("button", { name:/验收成果|更新事项/ })).toBeNull();
});
