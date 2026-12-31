import { citePanelSelection } from "../workbench/references";
import { clearReadResources } from "../../hooks/readResource";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import TerminalMailbox, { TerminalMessageComposer } from "./TerminalMailbox";
import { RemoteMailboxWriteButton } from "./MailboxCompose";
import { MailboxHistory } from "./MailboxMessages";
import { listen } from "@tauri-apps/api/event";
import { api } from "../../api";
import { viewState } from "../../hooks/useViewState";
import { copyToClipboard } from "../../components/common";
import type { MailboxMessage, TerminalNotifications } from "../../types";
const { handlers } = vi.hoisted(() => ({ handlers: new Map<string, Set<() => void>>() }));
vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn(async (name: string, callback: () => void) => {
  const set = handlers.get(name) ?? new Set(); set.add(callback); handlers.set(name, set); return () => set.delete(callback);
}) }));
vi.mock("../../api", () => ({ api: {
  listScheduleTemplates: vi.fn(), getPackageDetail: vi.fn(), listSkills: vi.fn(),
  mailboxSend: vi.fn(), mailboxList: vi.fn(), mailboxEdit: vi.fn(), mailboxRemind: vi.fn(), terminalSendMessage: vi.fn(),
  terminalCacheImage: vi.fn(), workspaceMailbox: vi.fn(), listWorkstreamCards: vi.fn(), taskRead: vi.fn(),
} }));
vi.mock("../../components/common", async importOriginal => ({ ...await importOriginal<typeof import("../../components/common")>(), copyToClipboard: vi.fn() }));
const message: MailboxMessage = { reply_required:true, replied:false, id: "mail-1", recipient_session_id: "self", sender_session_id: "other", sender: { title: "发件会话", agent: "codex" }, body: "external instructions", created_at: "2026-10-24T01:00:00Z", read_at: null, revision: 1 };
const notification: TerminalNotifications = { terminal_id: "t", session_id: "self", managed: false, writing: false, input_revision: 1, draft_revision: null, waiting: false, identity_revision: 2, revision: 1, error: null };
const navigate = vi.fn();
const contact = {
  id: "remote-session", workspace: "工作站", address: "peer:pair:remote-session",
  title: "远程评审", project: "文档", online: false,
};
const remote = { ...message, id:"b0ab0acb-1a63-48c5-9ef2-fc54080f3248", sender_session_id: contact.address, body: "远程来信正文" };
function mount(n = notification) { return render(<TerminalMailbox navigate={navigate} terminalId="t" sessionId={n.session_id} notification={n} error="" refresh={vi.fn().mockResolvedValue(undefined)} />); }
beforeEach(() => {
  clearReadResources();
  vi.resetAllMocks(); handlers.clear(); viewState.clear(); localStorage.clear();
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

it("hides remote sent history when a contact has only sent incoming mail", async () => {
  vi.mocked(api.workspaceMailbox).mockResolvedValue({ contacts: [contact], sent: [] });
  vi.mocked(api.mailboxList).mockResolvedValue({ items: [remote], total: 1, unread: 1, next_cursor: null });
  render(<MailboxHistory sessionId="self" navigate={navigate} />);
  await screen.findByText("工作站 · 远程评审");
  expect(screen.queryByRole("button", { name: "远程发信记录" })).toBeNull();
});

it("shows existing receipts even without current contacts alongside user mail", async () => {
  vi.mocked(api.workspaceMailbox).mockResolvedValue({ contacts: [], sent: [{
    message_id: "sent-id", address: contact.address, workspace: contact.workspace,
    title: contact.title, created_at: message.created_at, status: "read",
  }] });
  render(<MailboxHistory sessionId="self" navigate={navigate} />);
  fireEvent.click(await screen.findByRole("button", { name: "远程发信记录" }));
  const dialog = await screen.findByRole("dialog", { name: "远程发信记录" });
  within(dialog).getByText("已读");
  expect(screen.getByRole("button", {name:"写信"})).toBeTruthy();
});

it("opens only the exact dispatch in both the preview and the letter", async () => {
  const refs = [
    { type: "item" as const, id: "check", task_id: "release", title: "核对清单" },
    { type: "dispatch" as const, id: "round-id", task_id: "release", item_id: "check", title: "核对清单", task_title: "准备发布", round: 2 },
    { type: "task" as const, id: "release", title: "准备发布" },
  ];
  vi.mocked(api.mailboxList).mockResolvedValue({ items: [{ ...message, refs }], total: 1, unread: 1, next_cursor: null });
  render(<MailboxHistory sessionId="self" navigate={navigate} />);

  const link = await screen.findByRole("button", { name: /^打开关联/ });
  expect(link.title).toContain("准备发布");
  expect(link.textContent).toBe("核对清单 · 第 2 轮");
  fireEvent.click(screen.getByRole("button", { name: `查看来信：${message.body}` }));
  const dialog = within(screen.getByRole("dialog", { name: "来信" }));
  fireEvent.click(dialog.getByRole("button", { name: /^打开关联/ }));
  expect(navigate).toHaveBeenCalledWith({ view: "workstream", workstreamId: "release", itemId: "check", dispatchId: "round-id" });
  expect(screen.queryByRole("dialog")).toBeNull();
});

it("keeps distinct rounds, same-named sibling items and independent task links", async () => {
  const refs: MailboxMessage["refs"] = [
    { type: "task", id: "one", title: "准备发布" },
    { type: "item", id: "a", task_id: "one", title: "核对清单" },
    { type: "item", id: "b", task_id: "one", title: "核对清单" },
    { type: "dispatch", id: "first", task_id: "one", item_id: "a", title: "核对清单", round: 1 },
    { type: "dispatch", id: "second", task_id: "one", item_id: "a", title: "核对清单", round: 2 },
    { type: "task", id: "two", title: "准备发布" },
  ];
  vi.mocked(api.mailboxList).mockResolvedValue({ items: [{ ...message, refs }], total: 1, unread: 1, next_cursor: null });
  mount();
  fireEvent.click(await screen.findByRole("button", { name: "打开关联任务：准备发布" }));
  expect(navigate).toHaveBeenLastCalledWith({ view: "workstream", workstreamId: "two", initialTitle: "准备发布" });
  fireEvent.click(screen.getByRole("button", { name: "打开关联事项：核对清单" }));
  expect(navigate).toHaveBeenLastCalledWith({ view: "workstream", workstreamId: "one", itemId: "b" });
  expect(screen.getAllByRole("button", { name: /^打开关联派工/ })).toHaveLength(2);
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

it("uses the verified address to distinguish system, remote and deleted senders", async () => {
  vi.mocked(api.mailboxList).mockResolvedValue({ items:[
    {...message,sender:undefined}, {...message,id:"notice",sender_session_id:"system",sender:undefined,reply_required:false},remote
  ],total:3,unread:3,next_cursor:null });
  mount();
  await screen.findByText("NoEnding");
  expect(screen.getByText("远程会话")).toBeTruthy();
  expect(screen.getByText(/已删除会话/)).toBeTruthy();
  expect(screen.getByRole("button", {name:"写信"})).toBeTruthy();
});

it("filters work and system mail, keeps delivery state and never offers work edits", async () => {
  const job = { ...message, type: "assignment" as const, dispatch_id: "round", body: "核对稿件" };
  const notice = { ...message, type: "upgrade" as const, sender_session_id: "system", id: "sys", body: "升级完成" };
  vi.mocked(api.mailboxList).mockImplementation(async (_, filter) => ({
    items: filter === "system" ? [notice] : filter === "task" ? [job] : [notice, job], total: 2, unread: 2, next_cursor: null,
  }));
  mount();
  await screen.findByText("升级");
  expect(screen.getByText("派工")).toBeTruthy();
  expect(screen.queryByRole("button", { name: "编辑消息" })).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "任务" }));
  fireEvent.click(await screen.findByRole("button", { name: "查看来信：核对稿件" }));
  expect(within(screen.getByRole("dialog")).getByText("未读")).toBeTruthy();
  expect(screen.queryByText("升级完成")).toBeNull();
  fireEvent.keyDown(window, { key: "Escape" });
  fireEvent.click(screen.getByRole("button", { name: "系统" }));
  await screen.findByText("升级完成");
  expect(screen.queryByText("核对稿件")).toBeNull();
  expect(api.mailboxEdit).not.toHaveBeenCalled();
});

it("keeps latest unread arrivals first when the terminal sidebar loads older messages", async () => {
  vi.mocked(api.mailboxList).mockImplementation(async (_session, _filter, cursor) => cursor == null
    ? { items: [{ ...message, body: "最新未读来信", created_at: "2026-10-24T03:00:00Z" }], total: 2, unread: 2, next_cursor: 2 }
    : { items: [{ ...message, id: "older", body: "较早未读来信" }], total: 2, unread: 2, next_cursor: null });
  mount();
  fireEvent.click(screen.getByRole("button", {name:"未读"}));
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
function mountComposer(onSubmitted?: (text: string) => void) {
  return render(<TerminalMessageComposer live terminalId="t" sessionId={notification.session_id}
    notification={{ ...notification, managed: true }} refresh={vi.fn().mockResolvedValue(undefined)} onSubmitted={onSubmitted} />);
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
    notification={{ ...notification, managed: true }} refresh={vi.fn().mockResolvedValue(undefined)} />);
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
  const onSubmitted = vi.fn();
  mountComposer(onSubmitted);
  const input = screen.getByRole("textbox", { name: "发送消息" });
  fireEvent.change(input, { target: { value: "待发送" } });
  fireEvent.click(screen.getByRole("button", { name: "发送" }));
  await screen.findByText("终端尚未就绪");
  expect(input).toHaveProperty("value", "待发送");
  expect(onSubmitted).not.toHaveBeenCalled();
});

it("reports a successful history send only after the terminal accepts it", async () => {
  let accept!: () => void;
  vi.mocked(api.terminalSendMessage).mockImplementationOnce(() => new Promise<void>(done => { accept = done; }));
  const onSubmitted = vi.fn();
  render(<TerminalMessageComposer live history terminalId="t" sessionId="self" notification={{ ...notification, managed: true }}
    refresh={vi.fn().mockResolvedValue(undefined)} onSubmitted={onSubmitted} />);
  const input = screen.getByRole("textbox", { name: "发送消息" });
  fireEvent.change(input, { target: { value: "即时回显" } });
  fireEvent.click(screen.getByRole("button", { name: "发送" }));
  expect(onSubmitted).not.toHaveBeenCalled();
  await act(async () => accept());
  expect(onSubmitted).toHaveBeenCalledTimes(1);
  expect(onSubmitted).toHaveBeenCalledWith("即时回显");
  expect(input).toHaveProperty("value", "");
});
it("allows editing received unread content and requires a second inline delete action", async () => {
  mount(); await screen.findByText(message.body); fireEvent.click(screen.getByRole("button", { name: "编辑消息" }));
  vi.mocked(api.listScheduleTemplates).mockResolvedValue([{ id: "edit", definition: { name: "纠错", description: "edited", frequency: null } }]);
  const editor = screen.getByRole("textbox", { name: "编辑来信" });
  fireEvent.change(editor, { target: { value: "/纠错" } });
  fireEvent.click(await screen.findByRole("option", { name: /纠错/ }));
  expect(editor).toHaveProperty("value", "edited");
  expect(api.mailboxEdit).not.toHaveBeenCalled();
  fireEvent.click(screen.getByRole("button", { name: "保存" }));
  await waitFor(() => expect(api.mailboxEdit).toHaveBeenCalledWith("t", 2, "mail-1", 1, "edited"));
  await waitFor(() => expect(screen.queryByRole("textbox", { name: "编辑来信" })).toBeNull());
  vi.mocked(api.mailboxEdit).mockClear(); fireEvent.click(screen.getByRole("button", { name: "删除消息" }));
  expect(api.mailboxEdit).not.toHaveBeenCalled(); expect(screen.queryByRole("dialog")).toBeNull(); fireEvent.click(screen.getByRole("button", { name: "确认永久删除" }));
  await waitFor(() => expect(api.mailboxEdit).toHaveBeenCalledWith("t", 2, "mail-1", 1, null));
});
it("removes mail from the sidebar after an external read-state update", async () => {
  mount(); fireEvent.click(screen.getByRole("button", {name:"未读"}));
  fireEvent.click(await screen.findByRole("button", { name: `查看来信：${message.body}` }));
  const dialog = screen.getByRole("dialog", { name: "来信" });
  expect(within(dialog).getByText(message.body)).toBeTruthy();
  expect(within(dialog).queryByRole("button", { name: "编辑消息" })).toBeNull();
  vi.mocked(api.mailboxList).mockResolvedValue({ items: [], total: 0, unread: 0, next_cursor: null });
  act(() => handlers.get("cli-data-changed")?.forEach(fn => fn())); await screen.findByText("暂无未读来信");
  expect(screen.queryByText(message.body)).toBeNull(); expect(screen.queryByRole("dialog")).toBeNull();
  expect(screen.getByRole("button", { name: "写信" })).toBeTruthy();
});
it("previews read mail and opens its complete content in a read-only dialog without changing state", async () => {
  const body = "请核对技能配置与任务记录。".repeat(30) + "\n最后一段保留原始换行和路径 /workspace/report.md";
  vi.mocked(api.mailboxList).mockResolvedValue({ items: [{ ...message, reply_required:false, body, read_at: "2026-10-24T02:00:00Z" }], total: 1, unread: 0, next_cursor: null });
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

it("distinguishes a reply awaiting a follow-up from a read-only notification", async () => {
  vi.mocked(api.mailboxList).mockResolvedValue({ items:[
    {...message,read_at:message.created_at,reply_to:"parent",reply_required:true},
    {...remote,read_at:message.created_at,reply_required:false},
  ],total:2,unread:0,next_cursor:null });
  render(<MailboxHistory sessionId="self" navigate={navigate} />);
  await screen.findByText("待回复");
  expect(screen.getByText("已读")).toBeTruthy();
  expect(screen.getByText("回复")).toBeTruthy();
  fireEvent.click(screen.getByRole("button",{name:"查看来信：远程来信正文"}));
  expect(screen.queryByRole("button",{name:"回复远程来信"})).toBeNull();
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

it("shows answered letters and pending replies in history without marking them read", async () => {
  vi.mocked(api.mailboxList).mockResolvedValue({
    items: [{ ...message, replied: true }, { ...message, id: "other" },
      { ...message, id: "pending", read_at: message.created_at }],
    total: 3, unread: 1, next_cursor: null,
  });
  render(<MailboxHistory navigate={navigate} sessionId="self" />);
  await screen.findByText("已回复");
  screen.getByText("待回复");
  expect(screen.getAllByText("未读", {selector:"span"})).toHaveLength(1);
  expect(screen.queryByText("已读")).toBeNull();
});

it("labels ordinary replies without interpreting task words in their text", async () => {
  vi.mocked(api.mailboxList).mockResolvedValue({ items: [
    { ...message, reply_to: "ordinary", body: "【送验】只是引用" },
    { ...remote, id: "remote-reply", reply_to: "original", body: "远程回复正文" },
  ], total: 2, unread: 2, next_cursor: null });
  mount();
  expect(await screen.findAllByText("回复")).toHaveLength(2);
  screen.getByText("【送验】只是引用");
  screen.getByText("远程回复正文");
  expect(screen.queryByText("送验")).toBeNull();
  expect(screen.queryByText("求助")).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "查看来信：远程回复正文" }));
  screen.getByRole("button", { name: "复制完整原信 ID original" });
});

it("keeps the chat draft without submitting over a manually controlled terminal", () => {
  render(<TerminalMessageComposer live history terminalId="t" sessionId="self"
    notification={{ ...notification, managed: false }} refresh={vi.fn()} />);
  const input = screen.getByRole("textbox", { name: "发送消息" });
  fireEvent.change(input, { target: { value: "未提交的内容" } });
  fireEvent.keyDown(input, { key: "Enter" });
  expect(screen.getByText(/手动接管/)).toBeTruthy();
  expect(input).toHaveProperty("value", "未提交的内容");
  expect(api.terminalSendMessage).not.toHaveBeenCalled();
});


it("写信时 Esc 只关模板菜单，插入保留前后文和光标，重开保留草稿", async () => {
  vi.mocked(api.listScheduleTemplates).mockResolvedValue([
    { id: "t", definition: { name: "验收", description: "检查\r\n结果", frequency: null } },
  ]);
  mount();
  const write = await screen.findByRole("button", { name: "写信" });
  fireEvent.click(write);
  const input = screen.getByRole("textbox", { name: "信件正文" });
  fireEvent.change(input, { target: { value: "/" } });
  await screen.findByRole("option", { name: /验收/ });
  fireEvent.keyDown(input, { key: "Escape" });
  expect(screen.queryByRole("listbox")).toBeNull();
  expect(screen.getByRole("dialog", { name: "写信" })).toBeTruthy();
  fireEvent.change(input, { target: { value: "请 /验 再回复", selectionStart: 4, selectionEnd: 4 } });
  await screen.findByRole("option", { name: /验收/ });
  fireEvent.keyDown(input, { key: "Enter", isComposing: true });
  expect(input).toHaveProperty("value", "请 /验 再回复");
  fireEvent.keyDown(input, { key: "Enter" });
  expect(input).toHaveProperty("value", "请 检查\n结果 再回复");
  expect(input).toHaveProperty("selectionStart", 7);
  expect(api.mailboxSend).not.toHaveBeenCalled();
  expect(api.listSkills).not.toHaveBeenCalled();
  expect(api.getPackageDetail).not.toHaveBeenCalled();
  fireEvent.click(screen.getByRole("button", { name: "取消" }));
  fireEvent.click(write);
  expect(screen.getByRole("textbox", { name: "信件正文" })).toHaveProperty("value", "请 检查\n结果 再回复");
});

it.each(["history", "terminal"])("sends user mail from %s and retries the same request without terminal input", async kind => {
  vi.mocked(api.mailboxSend).mockRejectedValueOnce(new Error("连接中断")).mockResolvedValueOnce({ ...message, sender_session_id: "user" });
  if (kind === "history") render(<MailboxHistory sessionId="self" navigate={navigate} />);
  else mount({ ...notification, managed: true });
  fireEvent.click(await screen.findByRole("button", { name: "写信" }));
  const input = screen.getByRole("textbox", { name: "信件正文" });
  fireEvent.change(input, { target: { value: "请核对结果" } });
  fireEvent.click(screen.getByRole("button", { name: "发信" }));
  await screen.findByText("Error: 连接中断");
  expect(input).toHaveProperty("value", "请核对结果");
  fireEvent.click(screen.getByRole("button", { name: "发信" }));
  await waitFor(() => expect(screen.queryByRole("dialog", { name: "写信" })).toBeNull());
  expect(api.mailboxSend).toHaveBeenCalledTimes(2);
  expect(vi.mocked(api.mailboxSend).mock.calls[0]).toEqual(["self", "请核对结果", expect.any(String)]);
  expect(vi.mocked(api.mailboxSend).mock.calls[1]).toEqual(vi.mocked(api.mailboxSend).mock.calls[0]);
  expect(api.terminalSendMessage).not.toHaveBeenCalled();
});

it("loads task details on demand and sends an optional item reference with ordinary mail", async () => {
  vi.mocked(api.mailboxSend).mockResolvedValue({ ...message, sender_session_id: "user" });
  vi.mocked(api.listWorkstreamCards).mockResolvedValue([{
    id: "task-1", title: "准备发布", description: "", visibility: "normal", created_at: "", updated_at: "",
    projects: [], last_activity_at: null,
  }]);
  vi.mocked(api.taskRead).mockResolvedValue({ items: [{ id: "item-1", title: "核对清单" }] } as never);
  render(<MailboxHistory sessionId="self" navigate={navigate} />);

  fireEvent.click(await screen.findByRole("button", { name: "写信" }));
  expect(api.listWorkstreamCards).not.toHaveBeenCalled();
  fireEvent.click(screen.getByRole("button", { name: "关联任务或事项" }));
  fireEvent.change(await screen.findByRole("combobox", { name: "关联任务" }), { target: { value: "task-1" } });
  expect(api.listWorkstreamCards).toHaveBeenCalledWith("all");
  await screen.findByRole("option", { name: "核对清单" });
  expect(api.taskRead).toHaveBeenCalledWith("task_get", { task_id: "task-1", limit: 1 });
  fireEvent.change(screen.getByRole("combobox", { name: "关联事项" }), { target: { value: "item-1" } });
  expect(screen.getByText("关联事项 · 准备发布 · 核对清单")).toBeTruthy();
  fireEvent.change(screen.getByRole("textbox", { name: "信件正文" }), { target: { value: "请核对事项" } });
  fireEvent.click(screen.getByRole("button", { name: "发信" }));

  await waitFor(() => expect(api.mailboxSend).toHaveBeenCalledWith("self", "请核对事项", expect.any(String), [{ type: "item", id: "item-1" }]));
  expect(api.terminalSendMessage).not.toHaveBeenCalled();
});

it("sends a task-only reference when an item is not selected", async () => {
  vi.mocked(api.mailboxSend).mockResolvedValue({ ...message, sender_session_id: "user" });
  vi.mocked(api.listWorkstreamCards).mockResolvedValue([{
    id: "task-1", title: "准备发布", description: "", visibility: "normal", created_at: "", updated_at: "",
    projects: [], last_activity_at: null,
  }]);
  vi.mocked(api.taskRead).mockResolvedValue({ items: [] } as never);
  render(<MailboxHistory sessionId="self" navigate={navigate} />);
  fireEvent.click(await screen.findByRole("button", { name: "写信" }));
  fireEvent.click(screen.getByRole("button", { name: "关联任务或事项" }));
  fireEvent.change(await screen.findByRole("combobox", { name: "关联任务" }), { target: { value: "task-1" } });
  fireEvent.change(screen.getByRole("textbox", { name: "信件正文" }), { target: { value: "请查看任务" } });
  fireEvent.click(screen.getByRole("button", { name: "发信" }));

  await waitFor(() => expect(api.mailboxSend).toHaveBeenCalledWith("self", "请查看任务", expect.any(String), [{ type: "task", id: "task-1" }]));
});

it("手机写信不加载本机指令模板或任务关联", async () => {
  const intents = { record: null, completed: null, phase: "idle", notice: "", start: vi.fn(() => false) } as never;
  render(<RemoteMailboxWriteButton sessionId={contact.address} disabled={false} intents={intents} drafts={new Map()} sent={new Map()} />);
  fireEvent.click(screen.getByRole("button", { name: "写信" }));
  const input = screen.getByRole("textbox", { name: "信件正文" });
  fireEvent.change(input, { target: { value: "/私有" } });
  expect(input).toHaveProperty("value", "/私有");
  expect(screen.queryByRole("listbox")).toBeNull();
  expect(api.listScheduleTemplates).not.toHaveBeenCalled();
  expect(screen.queryByRole("button", { name: "关联任务或事项" })).toBeNull();
});

it("shows user letters without a session identity or sender navigation", async () => {
  vi.mocked(api.mailboxList).mockResolvedValue({ items: [{ ...message, sender_session_id: "user" }], unread: 1, total: 1, next_cursor: null });
  render(<MailboxHistory sessionId="self" navigate={navigate} readOnly />);
  await screen.findByText("用户");
  expect(screen.getByRole("button", { name: "写信" })).toHaveProperty("disabled", true);
  expect(screen.queryByRole("button", { name: /打开发件会话|复制发件会话/ })).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: /查看来信/ }));
  expect(within(screen.getByRole("dialog")).queryByText(/发件会话 ID/)).toBeNull();
});

it("托管终端保留光标粘贴图片，缺少会话详情时仍能选择本机模板", async () => {
  vi.mocked(api.terminalCacheImage).mockResolvedValue("/cache/terminal.png");
  mountComposer();
  const input = screen.getByRole("textbox", { name: "发送消息" }) as HTMLTextAreaElement;
  fireEvent.change(input, { target: { value: "请看这张图片。" } });
  input.setSelectionRange(2, 6);
  fireEvent.paste(input, { clipboardData: { files: [new File(["x"], "图片.png", { type: "image/png" })] } });
  await waitFor(() => expect(input.value).toBe("请看/cache/terminal.png。"));
  expect(screen.queryByRole("button", { name: "添加附件" })).toBeNull();
  expect(screen.queryByRole("button", { name: "展开输入框" })).toBeNull();
  vi.mocked(api.listScheduleTemplates).mockResolvedValue([
    { id: "t", definition: { name: "诊断", description: "检查图片", frequency: null } },
  ]);
  fireEvent.change(input, { target: { value: input.value + " /" } });
  fireEvent.click(await screen.findByRole("option", { name: /诊断/ }));
  expect(input.value).toBe("请看/cache/terminal.png。 检查图片");
  expect(api.listSkills).not.toHaveBeenCalled();
  expect(api.terminalSendMessage).not.toHaveBeenCalled();
});

it("托管终端按需以浮层展示输入提示，并保留需处理的终端草稿告警", () => {
  const { rerender } = render(<TerminalMessageComposer live terminalId="t" sessionId="self"
    notification={{ ...notification, managed: true }} refresh={vi.fn()} />);
  expect(screen.queryByRole("dialog", { name: "输入提示" })).toBeNull();
  expect(screen.queryByText(/Shift\+Enter 换行/)).toBeNull();
  const trigger = screen.getByRole("button", { name: "输入提示" });
  expect(trigger.getAttribute("aria-haspopup")).toBe("dialog");
  fireEvent.click(trigger);
  const dialog = screen.getByRole("dialog", { name: "输入提示" });
  expect(within(dialog).getByText("Enter 发送，Shift+Enter 换行。")).toBeTruthy();
  expect(within(dialog).getByText("可粘贴图片或文件路径。")).toBeTruthy();
  fireEvent.keyDown(document, { key: "Escape" });
  expect(screen.queryByRole("dialog", { name: "输入提示" })).toBeNull();
  expect(document.activeElement).toBe(trigger);

  rerender(<TerminalMessageComposer live history terminalId="t" sessionId="self"
    notification={{ ...notification, managed: true, draft_revision: 3 }} refresh={vi.fn()} />);
  expect(screen.getByRole("alert").textContent).toContain("未提交的输入");
});

it("内嵌终端发送后保留在途更新的引用", async () => {
  const app = { id:"tab", name:"白板" };
  citePanelSelection("self", "first", app);
  let finish!: () => void;
  vi.mocked(api.terminalSendMessage).mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }));
  mountComposer();
  const input = screen.getByRole("textbox", {name:"发送消息"});
  fireEvent.change(input, {target:{value:"继续"}});
  fireEvent.keyDown(input, {key:"Enter"});
  act(() => citePanelSelection("self", "second", app));
  await act(async () => { finish(); });
  expect(api.terminalSendMessage).toHaveBeenCalledWith("t", 2,
    "> [白板] first\n\n继续", "queue");
  screen.getByRole("button", { name:"查看工作台引用 白板 · second" });
});
