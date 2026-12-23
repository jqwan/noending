import { clearReadResources } from "../../hooks/readResource";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import TerminalMailbox, { TerminalMessageComposer } from "./TerminalMailbox";
import { MailboxHistory } from "./MailboxMessages";
import { listen } from "@tauri-apps/api/event";
import { api } from "../../api";
import { viewState } from "../../hooks/useViewState";
import { copyToClipboard } from "../../components/common";
import type { MailboxMessage, TerminalNotifications, WorkspaceMailbox } from "../../types";
const { handlers } = vi.hoisted(() => ({ handlers: new Map<string, Set<() => void>>() }));
vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn(async (name: string, callback: () => void) => {
  const set = handlers.get(name) ?? new Set(); set.add(callback); handlers.set(name, set); return () => set.delete(callback);
}) }));
vi.mock("../../api", () => ({ api: {
  taskRead: vi.fn(), mailboxList: vi.fn(), mailboxSend: vi.fn(), mailboxEdit: vi.fn(), mailboxRemind: vi.fn(), terminalSendMessage: vi.fn(),
  terminalCacheImage: vi.fn(), workspaceMailbox: vi.fn(), workspaceSend: vi.fn(),
} }));
vi.mock("../../components/common", async importOriginal => ({ ...await importOriginal<typeof import("../../components/common")>(), copyToClipboard: vi.fn() }));
const message: MailboxMessage = { kind:"normal", origin:"local", id: "mail-1", recipient_session_id: "self", sender_session_id: "other", sender: { title: "发件会话", agent: "codex" }, body: "external instructions", created_at: "2026-10-24T01:00:00Z", read_at: null, revision: 1 };
const notification: TerminalNotifications = { terminal_id: "t", session_id: "self", managed: false, writing: false, input_revision: 1, draft_revision: null, waiting: false, identity_revision: 2, revision: 1, error: null };
const navigate = vi.fn();
const contact = {
  id: "remote-session", workspace: "工作站", address: "peer:pair:remote-session",
  title: "远程评审", project: "文档", online: false,
};
const queued = { message_id: "sent-id", session: contact.address, status: "queued" as const, created_at: message.created_at };
const remote = { ...message, id:"b0ab0acb-1a63-48c5-9ef2-fc54080f3248", origin:"remote_user" as const, sender_session_id: contact.address, body: "远程来信正文" };
function mount(n = notification) { return render(<TerminalMailbox navigate={navigate} terminalId="t" sessionId={n.session_id} notification={n} error="" refresh={vi.fn().mockResolvedValue(undefined)} />); }
beforeEach(() => {
  clearReadResources();
  vi.resetAllMocks(); handlers.clear(); viewState.clear();
  vi.mocked(copyToClipboard).mockResolvedValue(true);
  vi.mocked(listen).mockImplementation(async (name,callback) => {
    const fn=callback as unknown as () => void; const set=handlers.get(name) ?? new Set<() => void>();set.add(fn);handlers.set(name,set);return () => {set.delete(fn);};
  });
  vi.mocked(api.mailboxList).mockResolvedValue({ items: [{ ...message }], total: 1, unread: 1, next_cursor: null });
  vi.mocked(api.mailboxEdit).mockResolvedValue({ ...message, body: "edited", revision: 2 });
  vi.mocked(api.mailboxRemind).mockResolvedValue(undefined);
  vi.mocked(api.terminalSendMessage).mockResolvedValue(undefined);
  vi.mocked(api.workspaceMailbox).mockResolvedValue({ contacts: [], sent: [] });
});
afterEach(cleanup);

it("keeps local delivery as the default, queues offline workspace mail once and displays actual delivery receipts", async () => {
  const routes: WorkspaceMailbox = { contacts: [contact], sent: [] };
  vi.mocked(api.workspaceMailbox).mockImplementation(async () => ({ ...routes }));
  let resolve!: (value: typeof queued) => void;
  vi.mocked(api.workspaceSend).mockImplementation(() => new Promise(done => { resolve = done; }));
  render(<MailboxHistory navigate={navigate} sessionId="self" />);
  await screen.findByRole("button", { name: /^查看来信/ });
  fireEvent.click(screen.getByRole("button", { name: "写信" }));
  fireEvent.click(await screen.findByRole("button", { name: "收件人：本机 · 本次对话" }));
  fireEvent.click(screen.getByRole("option", { name: /远程 · 工作站 · 远程评审/ }));
  expect(screen.getByText(/对方离线/)).toBeTruthy();
  expect(screen.getByText(/以本机用户身份发信/)).toBeTruthy();
  expect(screen.getByText("本次会话（self）")).toBeTruthy();
  expect(screen.getByRole("button", { name: /^收件人/ }).title).toContain(contact.address);
  const input = screen.getByLabelText("信件正文");
  const send = screen.getByRole("button", { name: "发送到远程信箱" });
  fireEvent.change(input, { target: { value: "信".repeat(5500) } });
  expect(send).toHaveProperty("disabled", true);
  fireEvent.change(input, { target: { value: "核对\n附件说明" } });
  fireEvent.click(send); fireEvent.click(send);
  expect(api.workspaceSend).toHaveBeenCalledTimes(1);
  expect(api.workspaceSend).toHaveBeenCalledWith("self", contact.address, "核对\n附件说明");
  expect(api.mailboxSend).not.toHaveBeenCalled();
  expect(api.terminalSendMessage).not.toHaveBeenCalled();
  const sent = { ...queued, address: contact.address, title: contact.title, workspace: contact.workspace };
  routes.sent = [sent];
  await act(async () => resolve(queued));
  fireEvent.click(screen.getByRole("button", { name: "投递记录" }));
  const records = await screen.findByRole("region", { name: "远程发信记录" });
  expect(within(records).getByText("待投递")).toBeTruthy();
  for (const [status, label] of [["delivered", "已送达"], ["read", "已读"], ["rejected", "已拒收"]] as const) {
    routes.sent = [{ ...sent, status }];
    fireEvent.click(screen.getByRole("button", { name: "刷新投递记录" }));
    await within(records).findByText(label);
  }
  expect(api.workspaceSend).toHaveBeenCalledTimes(1);
});

it("distinguishes two remote sessions of one agent without guessing a default", async () => {
  const agent = { ...contact, personal: true, agent_name: "评审员", online: true, tool: "codex" as const };
  const second = { ...agent, id: "12345678-abc", address: "peer:pair:12345678-abc", state: "busy" as const,
    work: { lead_count: 1, item_count: 0 } };
  vi.mocked(api.workspaceMailbox).mockResolvedValue({ contacts: [agent, second], sent: [] });
  vi.mocked(api.workspaceSend).mockResolvedValue({ ...queued, session: second.address });
  mount();
  await screen.findByRole("button", { name: /^查看来信/ });
  fireEvent.click(screen.getByRole("button", { name: "写信" }));
  fireEvent.click(await screen.findByRole("button", { name: /^收件人.*本机/ }));
  expect(screen.getByRole("option", { name: /评审员 · remote-s/ })).toBeTruthy();
  fireEvent.click(screen.getByRole("option", { name: /评审员 · 12345678 · Codex · 工作中 · 负责 1 项任务/ }));
  fireEvent.change(screen.getByLabelText("信件正文"), { target: { value: "确认进度" } });
  fireEvent.click(screen.getByRole("button", { name: "发送到远程信箱" }));
  await waitFor(() => expect(api.workspaceSend).toHaveBeenCalledWith("self", second.address, "确认进度"));
});

it("distinguishes identical names on different pairings and keeps the selected route and draft on failure", async () => {
  const second = { ...contact, address: "peer:other:remote-session" };
  vi.mocked(api.workspaceMailbox).mockResolvedValue({ contacts: [contact, second], sent: [] });
  vi.mocked(api.workspaceSend).mockRejectedValueOnce("待投递队列已满");
  mount();
  await screen.findByRole("button", { name: /^查看来信/ });
  fireEvent.click(screen.getByRole("button", { name: "写信" }));
  fireEvent.click(await screen.findByRole("button", { name: /^收件人/ }));
  expect(screen.getByRole("option", { name: /远程 pair\// })).toBeTruthy();
  fireEvent.click(screen.getByRole("option", { name: /远程 other\// }));
  fireEvent.change(screen.getByLabelText("信件正文"), { target: { value: "保留原稿" } });
  fireEvent.click(screen.getByRole("button", { name: "发送到远程信箱" }));
  await screen.findByText("待投递队列已满");
  expect(api.workspaceSend).toHaveBeenCalledWith("self", second.address, "保留原稿");
  expect(screen.getByRole("button", { name: /^收件人/ }).title).toContain(second.address);
  expect(screen.getByLabelText("信件正文")).toHaveProperty("value", "保留原稿");
  expect(api.mailboxSend).not.toHaveBeenCalled();
});

it("identifies remote users even with a local-looking sender and locks a reply to the scoped return address", async () => {
  vi.mocked(api.mailboxList).mockResolvedValue({ items: [remote], total: 1, unread: 1, next_cursor: null });
  vi.mocked(api.workspaceMailbox).mockResolvedValue({ contacts: [contact], sent: [] });
  vi.mocked(api.workspaceSend).mockResolvedValue(queued);
  mount();
  await screen.findByText("远程用户");
  await screen.findByText("工作站 · 远程评审");
  expect(screen.queryByRole("button", { name: /打开发件会话|复制发件会话|编辑消息/ })).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "查看来信：远程来信正文" }));
  fireEvent.click(await screen.findByRole("button", { name: "回复远程来信" }));
  const form = within(screen.getByRole("dialog", { name: "回复远程来信" }));
  expect(form.queryByRole("button", { name: /^收件人/ })).toBeNull();
  fireEvent.change(form.getByLabelText("信件正文"), { target: { value: "已收到" } });
  fireEvent.click(form.getByRole("button", { name: "发送到远程信箱" }));
  await waitFor(() => expect(screen.queryByRole("dialog", { name: "回复远程来信" })).toBeNull());
  expect(api.workspaceSend).toHaveBeenCalledWith("self", contact.address, "已收到");
  expect(api.mailboxSend).not.toHaveBeenCalled();
  expect(api.terminalSendMessage).not.toHaveBeenCalled();
  expect(navigate).not.toHaveBeenCalled();
});

it("keeps a revoked peer distinct from deleted local sessions and never reroutes a pending draft", async () => {
  const letter = { ...remote, id:"b0ab0acb-4ed7-4908-a223-44e79b00ac7a", origin:"remote_session" as const, sender: undefined };
  vi.mocked(api.mailboxList).mockResolvedValue({ items: [letter], total: 1, unread: 1, next_cursor: null });
  vi.mocked(api.workspaceMailbox).mockResolvedValue({ contacts: [contact], sent: [] });
  render(<MailboxHistory navigate={navigate} sessionId="self" />);
  await screen.findByText("远程会话");
  fireEvent.click(screen.getByRole("button", { name: "写信" }));
  fireEvent.click(await screen.findByRole("button", { name: /^收件人/ }));
  fireEvent.click(screen.getByRole("option", { name: /远程评审/ }));
  fireEvent.change(screen.getByLabelText("信件正文"), { target: { value: "不要改寄" } });
  vi.mocked(api.workspaceMailbox).mockResolvedValue({ contacts: [], sent: [] });
  await act(async () => { document.dispatchEvent(new Event("visibilitychange")); });
  expect(screen.getByText(/原收件人已不可用，信件未发送/)).toBeTruthy();
  expect(screen.getByLabelText("信件正文")).toHaveProperty("value", "不要改寄");
  expect(screen.getByRole("button", { name: "发送到远程信箱" })).toHaveProperty("disabled", true);
  fireEvent.submit(screen.getByLabelText("信件正文").closest("form")!);
  expect(api.workspaceSend).not.toHaveBeenCalled();
  expect(api.mailboxSend).not.toHaveBeenCalled();
  fireEvent.click(screen.getByRole("button", { name: "关闭弹窗" }));
  fireEvent.click(screen.getByRole("button", { name: "查看来信：远程来信正文" }));
  await screen.findByText(/回信地址已不可用/);
  expect(screen.queryByText(/已删除会话/)).toBeNull();
  expect(screen.queryByRole("button", { name: "回复远程来信" })).toBeNull();
});
it.each(["history", "terminal"])("opens and copies a sender independently from previewing mail in the %s", async kind => {
  if (kind === "history") render(<MailboxHistory sessionId="self" navigate={navigate} />);
  else mount();
  const sender = await screen.findByRole("button", { name: "打开发件会话：发件会话" });
  expect(sender.title).toContain("NoEnding ID：other");
  fireEvent.click(screen.getByRole("button", { name: "复制发件会话 ID" }));
  expect(copyToClipboard).toHaveBeenCalledWith("NoEnding ID：other");
  expect(screen.queryByRole("dialog")).toBeNull();
  expect(navigate).not.toHaveBeenCalled();
  fireEvent.click(sender);
  expect(navigate).toHaveBeenLastCalledWith({ view: "session", sessionId: "other", initialTitle: "发件会话", initialTool: "codex" });
  expect(screen.queryByRole("dialog")).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: `查看来信：${message.body}` }));
  const dialog = screen.getByRole("dialog", { name: "来信" });
  expect(within(dialog).getByText("other")).toBeTruthy();
  fireEvent.click(within(dialog).getByRole("button", { name: "打开发件会话：发件会话" }));
  expect(screen.queryByRole("dialog")).toBeNull();
  expect(navigate).toHaveBeenCalledTimes(2);
});

it("keeps deleted sender provenance copyable and distinguishes user mail", async () => {
  vi.mocked(api.mailboxList).mockResolvedValue({ items: [{ ...message, sender: undefined }, { ...message, id: "user-mail", origin:"user" as const, sender_session_id: null, sender: undefined }], total: 2, unread: 2, next_cursor: null });
  mount();
  expect(await screen.findByText("已删除会话 other")).toBeTruthy();
  expect(screen.getByText("用户")).toBeTruthy();
  expect(screen.queryByRole("button", { name: /^打开发件会话：/ })).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "复制发件会话 ID" }));
  expect(copyToClipboard).toHaveBeenCalledWith("NoEnding ID：other");
});

it("labels only local dispatch alerts as system mail without a sender session", async () => {
  const alert = { ...message, kind: "system" as const, sender: undefined, sender_session_id: "noending:dispatch", body: "调度异常提醒" };
  vi.mocked(api.mailboxList).mockResolvedValue({
    items: [alert, { ...alert, id: "remote", origin: "remote_session", body: "远程消息" }],
    total: 2, unread: 2, next_cursor: null,
  });
  mount();
  await screen.findByText("NoEnding 调度");
  screen.getByText("远程会话");
  expect(screen.queryByText(/已删除会话|^用户$/)).toBeNull();
  expect(screen.queryByRole("button", { name: /打开发件会话|复制发件会话/ })).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "查看来信：调度异常提醒" }));
  const dialog = within(screen.getByRole("dialog", { name: "来信" }));
  dialog.getByText("NoEnding 调度");
  expect(dialog.queryByText(/发件会话 ID|noending:dispatch/)).toBeNull();
  expect(navigate).not.toHaveBeenCalled();
});

it.each([["schedule", "定时指令"], ["system", "系统通知"]] as const)("displays immutable local %s mail without a session address", async (kind, label) => {
  const notice = { ...message, kind, sender: undefined, sender_session_id: `noending:${kind}`, body: "通知正文" };
  vi.mocked(api.mailboxList).mockResolvedValue({
    items: [notice, { ...notice, id: "remote", origin: "remote_session", body: "远程消息" }],
    total: 2, unread: 2, next_cursor: null,
  });
  mount();
  await screen.findByText("NoEnding");
  screen.getByText(label);
  screen.getByText("远程会话");
  expect(screen.queryByRole("button", { name: /编辑消息|删除消息|复制发件会话 ID/ })).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "查看来信：通知正文" }));
  const dialog = within(screen.getByRole("dialog", { name: "来信" }));
  dialog.getByText(label);
  expect(dialog.queryByText(/发件会话 ID|noending:/)).toBeNull();
});

it("keeps latest unread arrivals first when the terminal sidebar loads older messages", async () => {
  vi.mocked(api.mailboxList).mockImplementation(async (_session, _filter, cursor) => cursor == null
    ? { items: [{ ...message, body: "最新未读来信", created_at: "2026-10-24T03:00:00Z" }], total: 2, unread: 2, next_cursor: 2 }
    : { items: [{ ...message, id: "older", body: "较早未读来信" }], total: 2, unread: 2, next_cursor: null });
  mount();
  await screen.findByRole("button", { name: "查看来信：最新未读来信" });
  fireEvent.click(screen.getByRole("button", { name: "加载更多" }));
  await screen.findByRole("button", { name: "查看来信：较早未读来信" });
  expect(screen.getAllByRole("button", { name: /^查看来信：/ }).map(button => button.getAttribute("aria-label")))
    .toEqual(["查看来信：最新未读来信", "查看来信：较早未读来信"]);
  expect(api.mailboxList).toHaveBeenCalledWith("self", "unread", 2);
});

it("restores mailbox history on return while a fresh read is pending", async () => {
  const first = render(<MailboxHistory navigate={navigate} sessionId="self" />);
  await screen.findByRole("button", { name: `查看来信：${message.body}` });
  first.unmount();
  vi.mocked(api.mailboxList).mockImplementation(() => new Promise(() => {}));
  vi.mocked(api.workspaceMailbox).mockImplementation(() => new Promise(() => {}));
  render(<MailboxHistory navigate={navigate} sessionId="self" />);
  expect(screen.getByRole("button", { name: `查看来信：${message.body}` })).toBeTruthy();
  expect(screen.getByRole("heading", { name: "信箱（1）" })).toBeTruthy();
  expect(screen.queryByText("正在读取信箱…")).toBeNull();
});
function mountComposer() {
  return render(<TerminalMessageComposer live terminalId="t" sessionId={notification.session_id}
    notification={{ ...notification, managed: true }} refresh={vi.fn().mockResolvedValue(undefined)} />);
}

it("sends the direct message draft with Enter and leaves newlines and IME confirmation to the input", async () => {
  mountComposer();
  const input = await screen.findByRole("textbox", { name: "发送消息" });
  fireEvent.change(input, { target: { value: "请查看报告" } });

  expect(fireEvent.keyDown(input, { key: "Enter", shiftKey: true })).toBe(true);
  expect(fireEvent.keyDown(input, { key: "Enter", isComposing: true })).toBe(true);
  expect(fireEvent.keyDown(input, { key: "Enter", keyCode: 229 })).toBe(true);
  expect(fireEvent.keyDown(input, { key: "Enter", repeat: true })).toBe(false);
  expect(api.terminalSendMessage).not.toHaveBeenCalled();

  const body = "请查看报告\n" + "长消息".repeat(1000);
  fireEvent.change(input, { target: { value: body } });
  expect(fireEvent.keyDown(input, { key: "Enter" })).toBe(false);
  await waitFor(() => expect(input).toHaveProperty("value", ""));
  expect(api.mailboxSend).not.toHaveBeenCalled();
  expect(api.terminalSendMessage).toHaveBeenCalledTimes(1);
  expect(api.terminalSendMessage).toHaveBeenCalledWith("t", 2, body, "queue");
});
it("toggles the delivery icon without sending or changing the draft", async () => {
  mountComposer();
  const input = screen.getByRole("textbox", { name: "发送消息" });
  fireEvent.change(input, { target: { value: "立即处理" } });
  const toggle = screen.getByRole("button", { name: "发送模式：排队发送" });
  expect(toggle.getAttribute("aria-pressed")).toBe("false");
  fireEvent.click(toggle);
  expect(screen.getByRole("button", { name: "发送模式：立即插队" }).getAttribute("aria-pressed")).toBe("true");
  expect(input).toHaveProperty("value", "立即处理");
  expect(api.terminalSendMessage).not.toHaveBeenCalled();
  fireEvent.click(screen.getByRole("button", { name: "发送" }));
  await waitFor(() => expect(api.terminalSendMessage).toHaveBeenCalledWith("t", 2, "立即处理", "steer"));
  await waitFor(() => expect(toggle).toHaveProperty("disabled", false));
  fireEvent.click(toggle);
  expect(screen.getByRole("button", { name: "发送模式：排队发送" })).toBe(toggle);
});
it("keeps a pending send locked across history and terminal remounts", async () => {
  let complete!: () => void;
  vi.mocked(api.terminalSendMessage).mockImplementationOnce(() => new Promise<void>(done => { complete = done; }));
  const history = render(<TerminalMessageComposer live history terminalId="t" sessionId="self"
    notification={notification} refresh={vi.fn().mockResolvedValue(undefined)} />);
  fireEvent.change(screen.getByLabelText("发送消息"), { target: { value: "发一次" } });
  fireEvent.click(screen.getByRole("button", { name: "发送" }));
  history.unmount();
  mountComposer();
  expect(screen.getByLabelText("发送消息")).toHaveProperty("value", "发一次");
  expect(screen.getByRole("button", { name: "发送" })).toHaveProperty("disabled", true);
  await act(async () => complete());
  expect(screen.getByLabelText("发送消息")).toHaveProperty("value", "");
  expect(api.terminalSendMessage).toHaveBeenCalledTimes(1);
});

it("preserves a direct-message draft on submission failure", async () => {
  vi.mocked(api.terminalSendMessage).mockRejectedValueOnce("终端尚未就绪");
  mountComposer();
  const input = screen.getByRole("textbox", { name: "发送消息" });
  fireEvent.change(input, { target: { value: "待发送" } });
  fireEvent.click(screen.getByRole("button", { name: "发送" }));
  await screen.findByText("终端尚未就绪");
  expect(input).toHaveProperty("value", "待发送");
  expect(api.mailboxSend).not.toHaveBeenCalled();
});
it("allows editing received unread content and requires a second inline delete action", async () => {
  mount(); await screen.findByText(message.body); fireEvent.click(screen.getByRole("button", { name: "编辑消息" }));
  fireEvent.change(screen.getByRole("textbox", { name: "编辑来信" }), { target: { value: "edited" } }); fireEvent.click(screen.getByRole("button", { name: "保存" }));
  await waitFor(() => expect(api.mailboxEdit).toHaveBeenCalledWith("t", 2, "mail-1", 1, "edited"));
  await waitFor(() => expect(screen.queryByRole("textbox", { name: "编辑来信" })).toBeNull());
  vi.mocked(api.mailboxEdit).mockClear(); fireEvent.click(screen.getByRole("button", { name: "删除消息" }));
  expect(api.mailboxEdit).not.toHaveBeenCalled(); expect(screen.queryByRole("dialog")).toBeNull(); fireEvent.click(screen.getByRole("button", { name: "确认永久删除" }));
  await waitFor(() => expect(api.mailboxEdit).toHaveBeenCalledWith("t", 2, "mail-1", 1, null));
});
it("removes mail from the sidebar after an external read-state update", async () => {
  mount(); fireEvent.click(await screen.findByRole("button", { name: `查看来信：${message.body}` }));
  const dialog = screen.getByRole("dialog", { name: "来信" });
  expect(within(dialog).getByText(message.body)).toBeTruthy();
  expect(within(dialog).queryByRole("button", { name: "编辑消息" })).toBeNull();
  vi.mocked(api.mailboxList).mockResolvedValue({ items: [], total: 0, unread: 0, next_cursor: null });
  act(() => handlers.get("cli-data-changed")?.forEach(fn => fn())); await screen.findByText("暂无未读来信");
  expect(screen.queryByText(message.body)).toBeNull(); expect(screen.queryByRole("dialog")).toBeNull();
  expect(screen.getByRole("button", { name: "写信" })).toHaveProperty("disabled", false);
});
it("offers the same write-mail dialog in either mode and hides editing during automatic management", async () => {
  const view = mount();
  await screen.findByText(message.body);
  expect(screen.getByRole("button", { name: "编辑消息" })).toBeTruthy();
  expect(screen.queryByRole("button", { name: "提醒查信" })).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "写信" }));
  const dialog = screen.getByRole("dialog", { name: "写信" });
  fireEvent.change(within(dialog).getByRole("textbox", { name: "信件正文" }), { target: { value: "一封信" } });
  fireEvent.click(within(dialog).getByRole("button", { name: "发信" }));
  await waitFor(() => expect(api.mailboxSend).toHaveBeenCalledWith("self", "一封信",expect.any(String),undefined));
  await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  expect(api.terminalSendMessage).not.toHaveBeenCalled();
  view.rerender(<TerminalMailbox navigate={navigate} terminalId="t" sessionId="self"
    notification={{ ...notification, managed: true }} error="" refresh={vi.fn().mockResolvedValue(undefined)} />);
  expect(screen.queryByRole("button", { name: "编辑消息" })).toBeNull();
  expect(screen.queryByRole("button", { name: "删除消息" })).toBeNull();
  await waitFor(() => expect(screen.getByRole("button", { name: "写信" })).toHaveProperty("disabled", false));
});
it("previews read mail and opens its complete content in a read-only dialog without changing state", async () => {
  const body = "请核对技能配置与任务记录。".repeat(30) + "\n最后一段保留原始换行和路径 /workspace/report.md";
  vi.mocked(api.mailboxList).mockResolvedValue({ items: [{ ...message, body, read_at: "2026-10-24T02:00:00Z" }], total: 1, unread: 0, next_cursor: null });
  render(<MailboxHistory navigate={navigate} sessionId="self" />);
  const preview = await screen.findByRole("button", { name: /^查看来信：请核对/ });
  expect(screen.queryByText(/最后一段/)).toBeNull(); expect(screen.getByText("已读")).toBeTruthy();
  preview.focus(); fireEvent.click(preview);
  const dialog = screen.getByRole("dialog", { name: "来信" });
  expect(within(dialog).getByText(/最后一段/).textContent).toBe(body);
  expect(within(dialog).getByText(message.sender_session_id!)).toBeTruthy();
  expect(within(dialog).getByText(message.id)).toBeTruthy();
  fireEvent.keyDown(dialog, { key: "Escape" });
  expect(screen.queryByRole("dialog")).toBeNull(); expect(document.activeElement).toBe(preview);
  expect(screen.getByText("已读")).toBeTruthy();
  expect(api.mailboxEdit).not.toHaveBeenCalled();
  expect(screen.queryByRole("button", { name: "删除消息" })).toBeNull(); expect(screen.queryByRole("button", { name: "提醒查信" })).toBeNull(); expect(api.mailboxList).toHaveBeenCalledWith("self", "all");
});

it("shows the entire inbox count across pages while keeping every message accessible", async () => {
  vi.mocked(api.mailboxList).mockImplementation(async (_session, _filter, cursor) => cursor == null
    ? { items: [{ ...message, body: "最新消息", created_at: "2026-10-24T03:00:00Z" }], total: 3, unread: 1, next_cursor: 1 }
    : { items: [
      { ...message, id: "mail-2", body: "第二条完整消息", created_at: "2026-10-24T02:00:00Z", read_at: "2026-10-24T02:00:00Z" },
      { ...message, id: "mail-3", body: "最后一条完整消息", read_at: "2026-10-24T02:00:00Z" },
    ], total: 3, unread: 1, next_cursor: null });
  render(<MailboxHistory navigate={navigate} sessionId="self" />);
  await screen.findByRole("heading", { name: "信箱（3）" });
  expect(screen.getAllByRole("button", { name: /^查看来信：/ })).toHaveLength(1);
  fireEvent.click(screen.getByRole("button", { name: "加载更多" }));
  const last = await screen.findByRole("button", { name: "查看来信：最后一条完整消息" });
  expect(screen.getAllByRole("button", { name: /^查看来信：/ })).toHaveLength(3);
  expect(screen.getAllByRole("button", { name: /^查看来信：/ }).map(button => button.getAttribute("aria-label")))
    .toEqual(["查看来信：最新消息", "查看来信：第二条完整消息", "查看来信：最后一条完整消息"]);
  expect(screen.getByRole("heading", { name: "信箱（3）" })).toBeTruthy();
  expect(screen.queryByRole("button", { name: "加载更多" })).toBeNull();
  fireEvent.click(last);
  expect(within(screen.getByRole("dialog", { name: "来信" })).getByText("最后一条完整消息")).toBeTruthy();
});

it("sends user mail from session details without a running terminal and refreshes the history", async () => {
  const body = "完整正文\n" + "长消息".repeat(1000);
  const sent = { ...message, id: "user-mail", origin:"user" as const, sender_session_id: null, body };
  let finish!: (value: MailboxMessage) => void;
  vi.mocked(api.mailboxSend).mockImplementation(() => new Promise(resolve => { finish = resolve; }));
  render(<MailboxHistory navigate={navigate} sessionId="self" />);
  fireEvent.click(screen.getByRole("button", { name: "写信" }));
  const dialog = screen.getByRole("dialog", { name: "写信" });
  const submit = within(dialog).getByRole("button", { name: "发信" });
  expect(submit).toHaveProperty("disabled", true);
  fireEvent.change(within(dialog).getByRole("textbox", { name: "信件正文" }), { target: { value: body } });
  fireEvent.click(submit); fireEvent.click(submit);
  expect(api.mailboxSend).toHaveBeenCalledTimes(1);
  expect(api.mailboxSend).toHaveBeenCalledWith("self", body,expect.any(String),undefined);
  expect(within(dialog).getByRole("button", { name: "发送中…" })).toHaveProperty("disabled", true);
  vi.mocked(api.mailboxList).mockResolvedValue({ items: [message, sent], total: 2, unread: 2, next_cursor: null });
  await act(async () => { finish(sent); });
  await screen.findByRole("heading", { name: "信箱（2）" });
  expect(screen.queryByRole("dialog")).toBeNull();
  expect(screen.getByText("用户")).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: /^查看来信：完整正文/ }));
  expect(within(screen.getByRole("dialog", { name: "来信" })).getByText(/完整正文/).textContent).toBe(body);
  expect(api.mailboxRemind).not.toHaveBeenCalled();
  expect(api.mailboxEdit).not.toHaveBeenCalled();
});

it("keeps a failed draft available for retry and clears it when switching recipient sessions", async () => {
  vi.mocked(api.mailboxSend).mockRejectedValueOnce("保存失败").mockResolvedValueOnce({ ...message, origin:"user" as const, sender_session_id: null, body: "重试正文" });
  const view = render(<MailboxHistory navigate={navigate} sessionId="self" />);
  fireEvent.click(screen.getByRole("button", { name: "写信" }));
  fireEvent.change(screen.getByRole("textbox", { name: "信件正文" }), { target: { value: "重试正文" } });
  fireEvent.click(screen.getByRole("button", { name: "发信" }));
  expect(await screen.findByRole("alert")).toHaveProperty("textContent", "保存失败");
  expect(screen.getByRole("textbox", { name: "信件正文" })).toHaveProperty("value", "重试正文");
  fireEvent.click(screen.getByRole("button", { name: "发信" }));
  await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  const attempts = vi.mocked(api.mailboxSend).mock.calls;
  expect(attempts[1]).toEqual(attempts[0]);
  expect(attempts[1][2]).toHaveLength(36);
  fireEvent.click(screen.getByRole("button", { name: "写信" }));
  fireEvent.change(screen.getByRole("textbox", { name: "信件正文" }), { target: { value: "重试正文" } });
  fireEvent.click(screen.getByRole("button", { name: "发信" }));
  await waitFor(()=>expect(screen.queryByRole("dialog")).toBeNull());
  expect(attempts[2][2]).not.toEqual(attempts[1][2]);
  fireEvent.click(screen.getByRole("button", { name: "写信" }));
  fireEvent.change(screen.getByRole("textbox", { name: "信件正文" }), { target: { value: "只给原会话的草稿" } });
  view.rerender(<MailboxHistory navigate={navigate} sessionId="other" />);
  expect(screen.queryByRole("dialog")).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "写信" }));
  expect(screen.getByRole("textbox", { name: "信件正文" })).toHaveProperty("value", "");
  fireEvent.change(screen.getByRole("textbox", { name: "信件正文" }), { target: { value: "新会话消息" } });
  fireEvent.click(screen.getByRole("button", { name: "发信" }));
  await waitFor(() => expect(api.mailboxSend).toHaveBeenLastCalledWith("other", "新会话消息",expect.any(String),undefined));
});

it("renders only local user letters and immutable work instructions", async () => {
  const local = { ...message, origin:"user" as const, sender_session_id:null, sender:undefined };
  vi.mocked(api.mailboxList).mockResolvedValue({ items:[local,{...message,kind:"instruction",id:"notice",dispatch_id:"round"},remote],total:3,unread:3,next_cursor:null });
  mount();
  expect(await screen.findByText("用户")).toBeTruthy();
  expect(screen.getByText("工作指令")).toBeTruthy();
  expect(screen.getByText("远程用户")).toBeTruthy();
});

it("shows the personal agent and device, and replies only to the full remote address", async () => {
  const personal = { ...contact, personal: true, agent_name: "远端助手", online: true };
  const letter = { ...remote, id:"b0ab0acb-4ed7-4908-a223-44e79b00ac7a", origin:"remote_session" as const, sender: undefined };
  vi.mocked(api.mailboxList).mockResolvedValue({ items: [letter], total: 1, unread: 1, next_cursor: null });
  vi.mocked(api.workspaceMailbox).mockResolvedValue({ contacts: [personal], sent: [] });
  vi.mocked(api.workspaceSend).mockResolvedValue(queued);
  render(<MailboxHistory sessionId="self" navigate={navigate} />);
  await screen.findByText("远端助手");
  expect(screen.getByRole("img", { name: "来自 工作站" })).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: "查看来信：远程来信正文" }));
  fireEvent.click(await screen.findByRole("button", { name: "回复远程来信" }));
  fireEvent.change(screen.getByLabelText("信件正文"), { target: { value: "原路返回" } });
  fireEvent.click(screen.getByRole("button", { name: "发送到远程信箱" }));
  await waitFor(() => expect(api.workspaceSend).toHaveBeenCalledWith("self", personal.address, "原路返回"));
  expect(api.mailboxSend).not.toHaveBeenCalled();
});

it("opens only a verified local work letter's exact item and protects the original letter",async()=>{
  vi.mocked(api.mailboxList).mockResolvedValue({items:[{...message,kind:"instruction",dispatch_id:"dispatch"}],unread:1,total:1,next_cursor:null});
  vi.mocked(api.taskRead).mockResolvedValueOnce({items:[{id:"task"}]}).mockResolvedValueOnce({id:"dispatch",item_id:"item"});
  mount();
  fireEvent.click(await screen.findByRole("button",{name:/查看来信/}));
  expect(screen.queryByRole("button",{name:"删除消息"})).toBeNull();
  fireEvent.click(screen.getByRole("button",{name:"查看关联事项"}));
  await waitFor(()=>expect(navigate).toHaveBeenCalledWith({view:"workstream",workstreamId:"task",itemId:"item"}));
  expect(api.taskRead).toHaveBeenCalledWith("task_list",{dispatch_id:"dispatch",limit:2});
  expect(api.taskRead).toHaveBeenCalledWith("dispatch_get",{task_id:"task",dispatch_id:"dispatch"});
  expect(api.mailboxSend).not.toHaveBeenCalled();
});

it("copies the complete local ID of each letter even when their prefixes coincide",async()=>{
  const ids=["393a47db-dcae-4350-a042-778a1e3dea01","393a47db-20b0-49e5-88f5-07a6f150215f"];
  const write = vi.fn().mockResolvedValue(undefined);
  const original = Object.getOwnPropertyDescriptor(navigator,"clipboard");
  Object.defineProperty(navigator,"clipboard",{configurable:true,value:{writeText:write}});
  try {
    vi.mocked(api.mailboxList).mockResolvedValue({items:ids.map(id=>({...message,id})),unread:2,total:2,next_cursor:null});
    mount();
    const buttons = await screen.findAllByRole("button",{name:"复制完整来信 ID 393a47db"});
    expect(buttons).toHaveLength(2);
    for(const [index,button] of buttons.entries()){
      expect(button.textContent).toBe("393a47db");
      fireEvent.click(button);
      await within(button).findByText("已复制");
      expect(write).toHaveBeenNthCalledWith(index+1,ids[index]);
    }
  } finally {
    if (original) Object.defineProperty(navigator,"clipboard",original);
    else Reflect.deleteProperty(navigator,"clipboard");
  }
});

it("shows answered work in history without presenting it as fresh or marking it read", async () => {
  vi.mocked(api.mailboxList).mockResolvedValue({
    items: [{ ...message, kind:"instruction", dispatch_id: "order", dispatch_answered: true }, { ...message, id: "other" }],
    total: 2, unread: 1, next_cursor: null,
  });
  render(<MailboxHistory navigate={navigate} sessionId="self" />);
  await screen.findByText("已反馈");
  expect(screen.getAllByText("未读")).toHaveLength(1);
  expect(screen.queryByText("已读")).toBeNull();
});

it("labels typed local and remote feedback without interpreting ordinary text", async () => {
  vi.mocked(api.mailboxList).mockResolvedValue({ items: [
    { ...message, body: "【送验】只是引用" },
    { ...message, id:"block", kind: "normal", feedback: "blocked", dispatch_id:"b", reply_to:"work", body:"缺少设备" },
    { ...remote, id:"review", origin:"remote_session", kind: "normal", feedback: "review", dispatch_id:"r", reply_to:"work", body:"验证完成" },
  ], total:3, unread:3, next_cursor:null });
  mount();
  expect(await screen.findAllByText("送验")).toHaveLength(1);
  expect(screen.getByText("受阻")).toBeTruthy();
  expect(screen.getByText("【送验】只是引用")).toBeTruthy();
});
