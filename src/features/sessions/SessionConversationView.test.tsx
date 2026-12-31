import { open } from "@tauri-apps/plugin-dialog";
import { reconcileEchoes } from "./useChatTurn";
import { detail, session as makeSession } from "./sessionFixtures";
import { EVT_TERMINAL_ACTIVITY, notifyDataChanged } from "../../app/routes";
import { clearReadResources } from "../../hooks/readResource";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import SessionConversationView from "./SessionConversationView";
import SessionDetailView from "./SessionDetailView";
import { sessionDetailCache } from "./sessionDetailCache";
import { viewState } from "../../hooks/useViewState";
import { api } from "../../api";
import { invoke } from "@tauri-apps/api/core";
import type {
  SessionMessage,
  SessionMessageMark,
  SessionMessageWindow,
  SessionWindowMessage,
} from "../../types";

// 只覆盖阅读界面自己的规则：从最新一页打开、按 ordinal 拼页不重不乱、会话被改写时
// 回到最新、导航条跳转（含未加载的目标）、跳转后向下续读、读失败不当成空会话、
// 中间回复块的展开与收起。
vi.mock("@tauri-apps/plugin-dialog", () => ({ open: vi.fn() }));
vi.mock("@tauri-apps/api/event", () => ({ listen: async () => () => {} }));
vi.mock("../../api", () => ({
  api: {
    getOperationStatus: vi.fn().mockResolvedValue([]),
    getSessionTerminalStates: vi.fn(async (ids: string[]) => Object.fromEntries(ids.map(id => [id, { available: true, reason: null }]))),
    terminalNotifications: vi.fn(),
    getToolRuntimeSettings: async () => null,
    terminalSendMessage: vi.fn(), historySendMessage: vi.fn(), refreshSession: vi.fn(), terminalActivitySeen: vi.fn(),
    launchEmbeddedResume: vi.fn(),
    terminalList: vi.fn().mockResolvedValue([]),
    getToolStatus: vi.fn().mockResolvedValue({}),
    getSessionDetail: vi.fn(),
    listProjects: async () => [], getProjectFileRoots: vi.fn(), locateProjectFile: vi.fn(), listProjectFiles: vi.fn(),
    readProjectFile: vi.fn(), getProjectFileRevision: vi.fn(),
    listSessionSchedules: async () => [], mailboxList: vi.fn(),
    getSessionMessages: vi.fn(),
    getSessionMessageContext: vi.fn(),
    searchHistoryMessages: vi.fn(),
    searchSessionMailbox: vi.fn(),
    getSessionMailboxMessage: vi.fn(),
    getSessionTurnIntermediates: vi.fn(),
    getSessionUserMessageMarks: vi.fn(),
  },
}));
vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));

beforeEach(() => {
  clearReadResources();
  vi.resetAllMocks();
  vi.mocked(invoke).mockResolvedValue([] as never);
  vi.mocked(api.getOperationStatus).mockResolvedValue([]);
  vi.mocked(api.getSessionTerminalStates).mockImplementation(async ids => Object.fromEntries(ids.map(id => [id, { available: true, reason: null }])));
  vi.mocked(api.terminalList).mockResolvedValue([]);
  vi.mocked(api.getToolStatus).mockResolvedValue({});
  vi.mocked(api.mailboxList).mockResolvedValue({ items: [], total: 0, unread: 0, next_cursor: null });
  viewState.clear(); localStorage.clear(); sessionDetailCache.clear();
});
afterEach(() => {
  cleanup();
  vi.clearAllMocks();
  viewState.clear(); localStorage.clear(); sessionDetailCache.clear();
});

function session(id: string) {
  return makeSession(id, { title: "重构会话消息" });
}

function message(
  ordinal: number,
  role: SessionMessage["role"],
  content: string,
  over: Partial<SessionWindowMessage> = {},
): SessionWindowMessage {
  return {
    id: `m${ordinal}`,
    session_id: "me",
    sequence: ordinal,
    ordinal,
    role,
    content,
    ts: null,
    turn_final: true,
    source_identity_hash: "",
    ...over,
  };
}

function page(over: Partial<SessionMessageWindow> = {}): SessionMessageWindow {
  return { messages: [], generation: 1, total: 0, tail_ordinal: 0, remaining: 0, next_before_ordinal: null, ...over };
}

function mark(ordinal: number, preview: string): SessionMessageMark {
  return { ordinal, preview };
}

it("focuses the matching intermediate reply and continues into newer messages", async () => {
  vi.mocked(api.getSessionDetail).mockResolvedValue(detail(session("me")));
  vi.mocked(api.getSessionUserMessageMarks).mockResolvedValue([]);
  vi.mocked(api.getSessionMessageContext).mockResolvedValue(page({
    messages: [message(18, "user", "命中前文"), message(19, "assistant", "命中内容", { turn_final: false }), message(20, "assistant", "命中后文")],
    total: 24, tail_ordinal: 24, remaining: 17, next_before_ordinal: 17,
  }));
  vi.mocked(api.getSessionMessages).mockResolvedValue(page({ messages: [message(21, "user", "接下来的一条")], total: 24, tail_ordinal: 24 }));
  const { container } = render(<SessionConversationView sessionId="me" messageAnchor={{ id: "m19", requestId: 1 }} navigate={vi.fn()} />);
  const matched = await screen.findByText("命中内容");
  expect(document.activeElement).toBe(matched.closest('[aria-current="location"]'));
  expect(screen.getByText("命中前文")).toBeTruthy();
  expect(screen.getByText("命中后文")).toBeTruthy();
  expect(api.getSessionMessageContext).toHaveBeenCalledWith("me", "m19");
  expect(api.getSessionMessages).not.toHaveBeenCalled();

  fireEvent.scroll(sizeScroller(container, 1000, 400, 550));
  expect(await screen.findByText("接下来的一条")).toBeTruthy();
  expect(api.getSessionMessages).toHaveBeenCalledWith("me", { afterOrdinal: 20, limit: 60, includeIntermediates: true });
});

it("searches only this session from its header and opens the original unread mail", async () => {
  vi.mocked(api.getSessionMessages).mockResolvedValue(page());
  vi.mocked(api.searchHistoryMessages).mockResolvedValue({ items: [], has_more: false });
  vi.mocked(api.searchSessionMailbox).mockResolvedValue({ items: [
    { id: "old-mail", session_id: "me", title: "用户", timestamp: "2026-11-20T12:00:00Z", snippet: "「交接」…" },
  ], has_more: false });
  vi.mocked(api.getSessionMailboxMessage).mockResolvedValue({ id: "old-mail", reply_required:false, replied:false, recipient_session_id: "me", sender_session_id: "system",
    body: "交接内容的全文", created_at: "2026-11-20T12:00:00Z", read_at: null, revision: 0 });
  await renderConversation();
  const trigger = screen.getByRole("button", { name: "搜索当前会话" });
  fireEvent.click(trigger);
  const search = screen.getByRole("dialog", { name: "搜索当前会话" });
  fireEvent.change(within(search).getByRole("combobox"), { target: { value: "交接" } });
  await waitFor(() => expect(api.searchHistoryMessages).toHaveBeenCalledWith("交接", "me"));
  fireEvent.click(within(search).getByRole("button", { name: "信箱" }));
  fireEvent.click(await within(search).findByRole("option", { name: /用户.*交接/ }));

  const mail = screen.getByRole("dialog", { name: "来信" });
  expect(await within(mail).findByText("交接内容的全文")).toBeTruthy();
  expect(within(mail).getByText("未读")).toBeTruthy();
  expect(api.searchSessionMailbox).toHaveBeenCalledWith("me", "交接");
  expect(api.getSessionMailboxMessage).toHaveBeenCalledWith("me", "old-mail");
  expect(screen.queryByRole("dialog", { name: "搜索当前会话" })).toBeNull();
  fireEvent.keyDown(mail, { key: "Escape" });
  expect(screen.queryByRole("dialog", { name: "来信" })).toBeNull();
  expect(document.activeElement).toBe(trigger);
});

async function renderConversation(marks: SessionMessageMark[] = []) {
  vi.mocked(api.getSessionDetail).mockResolvedValue(detail(session("me")));
  vi.mocked(api.getSessionUserMessageMarks).mockResolvedValue(marks);
  let view!: ReturnType<typeof render>;
  await act(async () => { view = render(<SessionConversationView sessionId="me" navigate={vi.fn()} />); });
  return view.container;
}

it("shows the current assigned items beside chat", async () => {
  vi.mocked(invoke).mockResolvedValue([{
    task_id: "task-chat", title: "聊天派工", status: "active", role: "worker",
    items: [{ id: "chat-item", title: "处理聊天任务", status: "active", blocked: false,
      activity_status: "待接单", dispatch_id: "chat-dispatch" }],
  }, {
    task_id: "task-lead", title: "负责人工作", status: "active", role: "lead", items: [],
  }] as never);
  vi.mocked(api.getSessionMessages).mockResolvedValue(page());
  vi.mocked(api.getSessionUserMessageMarks).mockResolvedValue([]);
  await renderConversation();
  expect(await screen.findByRole("region", { name: "当前任务与事项" })).toBeTruthy();
  expect(screen.getByText("聊天派工")).toBeTruthy();
  expect(within(screen.getByRole("complementary")).getByText("负责人工作")).toBeTruthy();
  expect(invoke).toHaveBeenCalledWith("session_task_work", { sessionId: "me" });
});

it("resumes and sends once, then reconciles the echo and reuses the verified terminal", async () => {
  vi.mocked(api.getSessionMessages).mockResolvedValue(page());
  const row = { terminal_id: "pty", session_id: "me", identity_revision: 9, live: true, agent: "codex" as const,
    cwd: null, created_at: "2026-10-25", exit_code: null, session_title: "当前会话" };
  vi.mocked(api.historySendMessage).mockImplementation(async () => {
    vi.mocked(api.terminalList).mockResolvedValue([row]);
    return "pty";
  });
  vi.mocked(api.terminalNotifications).mockResolvedValue({
    ...row, writing: false, managed: true, revision: 1, input_revision: 1, draft_revision: null, waiting: false, error: null,
  });
  await renderConversation();
  const draft = await screen.findByRole("textbox", { name: "发送消息" });
  fireEvent.change(draft, { target: { value: "请继续" } });
  fireEvent.keyDown(draft, { key: "Enter", isComposing: true });
  expect(api.historySendMessage).not.toHaveBeenCalled();
  fireEvent.keyDown(draft, { key: "Enter" });
  await screen.findByText("请继续");
  expect(api.historySendMessage).toHaveBeenCalledWith("me", "请继续");
  expect(api.historySendMessage).toHaveBeenCalledTimes(1);
  await waitFor(() => expect(api.terminalNotifications).toHaveBeenCalled());
  expect(api.terminalSendMessage).not.toHaveBeenCalled();
  const input = screen.getByRole("textbox", { name: "发送消息" });
  expect(input).toHaveProperty("value", "");
  expect(document.activeElement).toBe(input);
  fireEvent.change(input, { target: { value: "补充" } });
  fireEvent.click(screen.getByRole("button", { name: "发送模式：排队发送" }));
  fireEvent.keyDown(input, { key: "Enter" });
  await waitFor(() => expect(input).toHaveProperty("value", ""));
  expect(api.terminalSendMessage).toHaveBeenCalledWith("pty", 9, "补充", "steer");
  expect(api.terminalSendMessage).toHaveBeenCalledTimes(1);
  vi.mocked(api.getSessionDetail).mockResolvedValue(detail({ ...session("me"), latest_message_seq: 4 }));
  vi.mocked(api.getSessionMessages).mockResolvedValue(page({ messages: [message(1, "user", "请继续"), message(2, "assistant", "新回复")], total: 2, tail_ordinal: 2 }));
  act(() => notifyDataChanged([]));
  await screen.findByText("新回复", { selector: ".body" });
  expect(screen.getAllByText("请继续")).toHaveLength(1);
  expect(screen.getAllByText("补充")).toHaveLength(1);
  expect(screen.getByRole("textbox", { name: "发送消息" })).toBe(input);
});

it("presents new transcript rows in full and keeps the current turn expanded until completion", async () => {
  const term = { terminal_id: "chat", session_id: "me", identity_revision: 1, live: true, agent: "codex" as const,
    cwd: null, created_at: "2026-10-25", exit_code: null, session_title: "当前会话",
    activity: { state: "working" as const, revision: 1, unread: false } };
  vi.mocked(api.terminalList).mockResolvedValue([term]);
  vi.mocked(api.terminalNotifications).mockResolvedValue({
    ...term, writing: false, managed: true, revision: 1, input_revision: 1, draft_revision: null, waiting: false, error: null,
  });
  const user = message(1, "user", "请处理");
  const first = message(2, "assistant", "进度一");
  vi.mocked(api.getSessionMessages).mockResolvedValue(page({ messages: [user, first], total: 2, tail_ordinal: 2 }));
  const container = await renderConversation();
  await screen.findByText("正在处理");
  expect(screen.queryByRole("button", { name: "立即显示完整消息" })).toBeNull();
  const text = "新的进度".repeat(100);
  vi.mocked(api.getSessionDetail).mockResolvedValue(detail({ ...session("me"), latest_message_seq: 3 }));
  const next = message(3, "assistant", text, { turn: { boundary_ordinal: 1, boundary_ts: null, count: 1 } });
  vi.mocked(api.getSessionMessages).mockResolvedValue(page({ messages: [user, next], tail_ordinal: 3, total: 3 }));
  act(() => notifyDataChanged([]));
  const incoming = await screen.findByText(text, { selector: ".body" });
  expect(screen.getByText("进度一")).toBeTruthy();
  expect(screen.queryByText("1 条中间回复")).toBeNull();
  expect(incoming.getAttribute("aria-live")).toBe("polite");
  expect(incoming.closest("article")?.querySelector('[aria-label="复制消息"]')).toBeTruthy();
  vi.mocked(api.terminalList).mockResolvedValue([{ ...term, activity: { state: "completed", revision: 2, unread: false } }]);
  act(() => { window.dispatchEvent(new CustomEvent(EVT_TERMINAL_ACTIVITY)); });
  await screen.findByText("1 条中间回复");
  expect(screen.queryByText("进度一")).toBeNull();
  expect(container.querySelector('[data-seq="3"] .body')).toBe(incoming);
});

it.each(["codex", "claude_code", "pi", "antigravity"] as const)(
  "shows each live %s reply once across sequential and batched updates", async agent => {
    const term = { terminal_id: "t", session_id: "me", identity_revision: 1, live: true, agent,
      cwd: null, created_at: "2026-10-25", exit_code: null, session_title: "测试",
      activity: { state: "working" as const, revision: 1, unread: false } };
    vi.mocked(api.terminalList).mockResolvedValue([term]);
    vi.mocked(api.terminalNotifications).mockResolvedValue({
      ...term, writing: false, managed: true, revision: 1, input_revision: 1, draft_revision: null, waiting: false, error: null,
    });
    const all = [message(1, "user", "执行"), ...[2, 3, 4, 5, 6].map(i => message(i, "assistant", "进度" + i))];
    let end = 2;
    vi.mocked(api.getSessionDetail).mockImplementation(async () => detail({ ...session("me"), agent,
      source_kind: agent === "antigravity" ? "antigravity_cli" : agent, latest_message_seq: end }));
    vi.mocked(api.getSessionUserMessageMarks).mockResolvedValue([]);
    vi.mocked(api.getSessionMessages).mockImplementation(async (_, options) => {
      const last = { ...all[end - 1], turn: end > 2 ? { boundary_ordinal: 1, boundary_ts: null, count: end - 2 } : undefined };
      // SQLite's before_ordinal upper bound is inclusive.
      const messages = options?.includeIntermediates
        ? all.slice(0, options.beforeOrdinal ?? end).slice(-(options.limit ?? 60))
        : [all[0], last];
      return page({ messages, total: end, tail_ordinal: end });
    });
    const { container } = render(<SessionConversationView sessionId="me" navigate={vi.fn()} />);
    await screen.findByText("正在处理");
    const first = await screen.findByText("进度2");
    for (end of [3, 4, 6]) {
      act(() => notifyDataChanged([]));
      await waitFor(() => expect(container.querySelector('[data-seq="' + end + '"] .body')?.textContent).toBe("进度" + end));
      await waitFor(() => expect(Array.from(container.querySelectorAll(".event .body"), el => el.textContent))
        .toEqual(all.slice(0, end).map(m => m.content)));
      expect(container.querySelectorAll(".turn-block")).toHaveLength(0);
      expect(screen.getByText("进度2")).toBe(first);
    }
    vi.mocked(api.terminalList).mockResolvedValue([{ ...term, activity: { state: "completed", revision: 2, unread: false } }]);
    act(() => { window.dispatchEvent(new CustomEvent(EVT_TERMINAL_ACTIVITY)); });
    await screen.findByText("4 条中间回复");
    expect(container.querySelectorAll(".turn-block")).toHaveLength(1);
    vi.mocked(api.getSessionTurnIntermediates).mockResolvedValue({ messages: all.slice(1, -1), truncated: false });
    fireEvent.click(screen.getByText("4 条中间回复"));
    await screen.findByText("进度2");
    expect(Array.from(container.querySelectorAll(".event .body"), el => el.textContent)).toEqual(all.map(m => m.content));
  });

it("keeps the overflow fold disjoint from the visible replies of a long running turn", async () => {
  const term = { terminal_id: "long", session_id: "me", identity_revision: 1, live: true, agent: "codex" as const,
    cwd: null, created_at: "2026-10-25", exit_code: null, session_title: "测试",
    activity: { state: "working" as const, revision: 1, unread: false } };
  vi.mocked(api.terminalList).mockResolvedValue([term]);
  vi.mocked(api.terminalNotifications).mockResolvedValue({
    ...term, writing: false, managed: true, revision: 1, input_revision: 1, draft_revision: null, waiting: false, error: null,
  });
  const question = message(1, "user", "长任务");
  const replies = Array.from({ length: 62 }, (_, i) => message(i + 2, "assistant", "回复" + (i + 2)));
  const tail = { ...replies[61], turn: { boundary_ordinal: 1, boundary_ts: null, count: 61 } };
  vi.mocked(api.getSessionMessages).mockImplementation(async (_, options) => page({
    messages: options?.includeIntermediates ? replies.slice(2, -1) : [question, tail], total: 63, tail_ordinal: 63,
  }));
  vi.mocked(api.getSessionTurnIntermediates).mockResolvedValue({ messages: replies.slice(0, 2), truncated: false });
  const container = await renderConversation();
  fireEvent.click(await screen.findByText("2 条中间回复"));
  await screen.findByText("回复2");
  expect(api.getSessionTurnIntermediates).toHaveBeenCalledWith("me", 1, 4);
  expect(Array.from(container.querySelectorAll(".event .body"), el => el.textContent))
    .toEqual([question, ...replies].map(m => m.content));
});

it.each(["archived", "desktop", "unavailable"])("keeps %s sessions read-only", async kind => {
  const row = session("me");
  if (kind === "archived") row.archived_at = "2026-12-24";
  if (kind === "desktop") row.agent = "dsh";
  if (kind === "unavailable") vi.mocked(api.getSessionTerminalStates).mockResolvedValue({ me: { available: false, reason: "不可用" } });
  vi.mocked(api.getSessionDetail).mockResolvedValue(detail(row));
  vi.mocked(api.getSessionUserMessageMarks).mockResolvedValue([]);
  vi.mocked(api.getSessionMessages).mockResolvedValue(page({ messages: [message(1, "user", "可阅读")], tail_ordinal: 1, total: 1 }));
  render(<SessionConversationView sessionId="me" navigate={vi.fn()} />);
  await screen.findByText("可阅读");
  expect(screen.getByRole("button", { name: "历史消息" })).toBeTruthy();
  expect(screen.queryByRole("textbox", { name: "发送消息" })).toBeNull();
});

it("shares sidebar visibility and width with the session detail page while retaining the reader's messages", async () => {
  vi.mocked(api.getSessionDetail).mockResolvedValue(detail(session("me")));
  const first = render(<SessionDetailView sessionId="me" navigate={vi.fn()} />);
  await screen.findByRole("button", { name: "收起详情栏" });
  fireEvent.keyDown(screen.getByRole("separator", { name: "详情栏宽度" }), { key: "End" });
  fireEvent.click(screen.getByRole("button", { name: "收起详情栏" }));
  first.unmount(); viewState.clear();

  vi.mocked(api.getSessionMessages).mockResolvedValue(page({ messages: [message(1, "user", "正在阅读的历史消息")], total: 1, tail_ordinal: 1 }));
  await renderConversation();
  expect(screen.getByText("正在阅读的历史消息")).toBeTruthy();
  expect(screen.queryByRole("complementary", { name: "详情栏" })).toBeNull();
  await act(async () => { fireEvent.click(screen.getByRole("button", { name: "展开详情栏" })); });
  expect(screen.getByRole("separator", { name: "详情栏宽度" }).getAttribute("aria-valuenow")).toBe("1000");
  expect(screen.queryByRole("region", { name: "会话信息" })).toBeNull();
  const panel = screen.getByRole("complementary", { name: "详情栏" });
  expect(within(panel).getByRole("region", { name: "信箱" })).toBeTruthy();
  expect(within(panel).getByRole("region", { name: "指令" })).toBeTruthy();
  expect(within(panel).getByRole("button", { name: "写信" })).toBeTruthy();
  expect(screen.getAllByRole("button", { name: "写信" })).toHaveLength(1);
  expect(api.terminalNotifications).not.toHaveBeenCalled();
  fireEvent.click(screen.getByRole("button", { name: "收起详情栏" }));
  expect(screen.getByText("正在阅读的历史消息")).toBeTruthy();
});

it("refreshes session metadata without replacing the loaded message window or moving its reading position", async () => {
  let current = detail({ ...session("me"), title: "原会话标题" });
  vi.mocked(api.getSessionDetail).mockImplementation(async () => current);
  vi.mocked(api.getSessionUserMessageMarks).mockResolvedValue([]);
  vi.mocked(api.getSessionMessages).mockResolvedValue(page({ messages: [message(1, "user", "已加载的历史消息")], total: 1, tail_ordinal: 1 }));
  let view!: ReturnType<typeof render>;
  await act(async () => { view = render(<SessionConversationView sessionId="me" navigate={vi.fn()} />); });
  const scroller = sizeScroller(view.container, 2000, 400, 800);
  fireEvent.scroll(scroller);
  vi.mocked(api.getSessionMessages).mockResolvedValue(page({ messages: [message(2, "user", "刷新后的最新一页")], total: 2, tail_ordinal: 2 }));
  current = detail({ ...current.session, title: "更新后的会话标题" }, { can_rename: true });
  act(() => notifyDataChanged([]));
  await screen.findByText("更新后的会话标题");
  fireEvent.click(screen.getByRole("button", { name: "更多操作" }));
  screen.getByRole("menuitem", { name: "重命名" });
  expect(screen.getByText("已加载的历史消息")).toBeTruthy();
  expect(screen.queryByText("刷新后的最新一页")).toBeNull();
  expect(scroller.scrollTop).toBe(800);
});

/** 给滚动列装上 jsdom 不会算的几何量，才能分别命中「向上/向下加载」的判定。 */
function sizeScroller(container: HTMLElement, scrollHeight: number, clientHeight: number, scrollTop: number) {
  const node = container.querySelector(".conversation-scroll") as HTMLDivElement;
  Object.defineProperty(node, "scrollHeight", { configurable: true, value: scrollHeight });
  Object.defineProperty(node, "clientHeight", { configurable: true, value: clientHeight });
  node.scrollTop = scrollTop;
  return node;
}

/**
 * 给滚动列和每一行装上随 scrollTop 变化的几何：第 i 行占 100px。jsdom 不排版，
 * 不装这套就量不出「那一行还在原来的位置」——行的位置是锚定的唯一依据。
 */
function fakeRows(container: HTMLElement, rowHeight = 100, clientHeight = 150) {
  const scroller = container.querySelector(".conversation-scroll") as HTMLDivElement;
  const rows = () => [...scroller.querySelectorAll<HTMLElement>("[data-seq]")];
  const box = (top: number, height: number) => ({
    top, bottom: top + height, left: 0, right: 400, width: 400, height, x: 0, y: top,
    toJSON: () => ({}),
  }) as DOMRect;
  Object.defineProperty(scroller, "scrollHeight", { configurable: true, get: () => rows().length * rowHeight });
  Object.defineProperty(scroller, "clientHeight", { configurable: true, value: clientHeight });
  scroller.getBoundingClientRect = () => box(0, clientHeight);
  for (const row of rows()) {
    // 位置按当次的行序现算：插入更早的消息后，同一行的下标会变。
    row.getBoundingClientRect = () => box(rows().indexOf(row) * rowHeight - scroller.scrollTop, rowHeight);
  }
  return scroller;
}

it("collapses each turn's intermediates into a block that expands and collapses in place", async () => {
  // 一轮带 2 条中间回复（10:00:00 提问 → 10:03:04 最终回复 = 3 分 4 秒），
  // 另一轮没有中间回复：默认收起，展开就地插入提问与最终回复之间，收起即丢。
  vi.mocked(api.getSessionMessages).mockResolvedValue(page({
    messages: [
      message(4, "user", "第四问", { sequence: 104, ts: "2026-10-05T10:00:00+08:00" }),
      message(7, "assistant", "最终回答", {
        sequence: 107,
        ts: "2026-10-05T10:03:04+08:00",
        turn: { boundary_ordinal: 4, boundary_ts: "2026-10-05T10:00:00+08:00", count: 2 },
      }),
      message(8, "user", "第五问"),
      message(9, "assistant", "直接的回答"),
    ],
    total: 7,
    tail_ordinal: 9,
    remaining: 0,
    next_before_ordinal: null,
  }));
  vi.mocked(api.getSessionTurnIntermediates).mockResolvedValue({
    messages: [
      message(5, "assistant", "中间一", { sequence: 105, turn_final: false }),
      message(6, "assistant", "中间二", { sequence: 106, turn_final: false }),
    ],
    truncated: false,
  });

  await renderConversation();

  // 默认收起：只有摘要一行，中间回复不出现；没有中间回复的轮没有块。
  await screen.findByText("第四问");
  expect(screen.getByText(/^#4\s/)).toBeTruthy();
  expect(screen.getByText(/^#7\s/)).toBeTruthy();
  screen.getByRole("button", { name: "已工作 3 分 4 秒 · 2 条中间回复" });
  expect(screen.queryByText("中间一")).toBeNull();
  expect(document.querySelectorAll(".turn-toggle")).toHaveLength(1);

  // 展开：取数范围正是 [boundary, final)，中间消息按序插在提问与最终回复之间。
  fireEvent.click(screen.getByRole("button", { name: /已工作 3 分 4 秒/ }));
  await screen.findByText("中间一");
  screen.getByText("中间二");
  expect(api.getSessionTurnIntermediates).toHaveBeenCalledWith("me", 4, 7);
  const rendered = [...document.querySelectorAll(".conversation-scroll .event")]
    .map((el) => el.getAttribute("data-seq"));
  expect(rendered).toEqual(["104", "105", "106", "107", "8", "9"]);
  expect(screen.getByText("#5")).toBeTruthy();
  expect(screen.getByText("#6")).toBeTruthy();
  expect(screen.queryByText(/^#10[4-7](\s|$)/)).toBeNull();

  // 收起即丢：中间消息消失，摘要还在；再展开是再取一次。
  fireEvent.click(screen.getByRole("button", { name: /已工作 3 分 4 秒/ }));
  await waitFor(() => expect(screen.queryByText("中间一")).toBeNull());
  screen.getByRole("button", { name: /已工作 3 分 4 秒/ });
  fireEvent.click(screen.getByRole("button", { name: /已工作 3 分 4 秒/ }));
  await screen.findByText("中间一");
  expect(api.getSessionTurnIntermediates).toHaveBeenCalledTimes(2);
});

it("says so in the block when a turn's intermediates were cut short", async () => {
  vi.mocked(api.getSessionMessages).mockResolvedValue(page({
    messages: [
      message(4, "user", "第四问"),
      message(9, "assistant", "最终回答", {
        turn: { boundary_ordinal: 4, boundary_ts: null, count: 3 },
      }),
    ],
    total: 6,
    tail_ordinal: 9,
    remaining: 0,
    next_before_ordinal: null,
  }));
  vi.mocked(api.getSessionTurnIntermediates).mockResolvedValue({
    messages: [
      message(5, "assistant", "中间一", { turn_final: false }),
      message(6, "assistant", "中间二", { turn_final: false }),
    ],
    truncated: true,
  });

  await renderConversation();

  // 两端时间戳缺一个就给不出时长：摘要退化为条数。
  fireEvent.click(await screen.findByRole("button", { name: "3 条中间回复" }));
  await screen.findByText("中间二");
  screen.getByText(/只显示了前 2 条/);
});

it("requests the older cursor and merges an overlapping page once in ordinal order", async () => {
  // 第二页与已加载的内容重叠（序号 3 又来一次）、并且自己就是乱序的：
  // 同一 ordinal 只留一条，最终顺序仍严格按 ordinal——不会出现「563 下一条是 504」。
  vi.mocked(api.getSessionMessages)
    .mockResolvedValueOnce(page({
      messages: [message(2, "user", "第二句"), message(3, "user", "第三句"), message(4, "assistant", "第四句")],
      total: 3,
      tail_ordinal: 4,
      remaining: 1,
      next_before_ordinal: 1,
    }))
    .mockResolvedValueOnce(page({
      messages: [message(3, "user", "第三句"), message(0, "assistant", "第零句"), message(1, "user", "第一句")],
      total: 3,
      tail_ordinal: 4,
      remaining: 0,
      next_before_ordinal: null,
    }));

  await renderConversation();

  fireEvent.click(await screen.findByRole("button", { name: "加载更早的消息（还有 1 条）" }));
  await screen.findByText("第一句");

  expect(api.getSessionMessages).toHaveBeenLastCalledWith("me", { beforeOrdinal: 1, limit: expect.any(Number) });
  expect(screen.queryByRole("button", { name: /加载更早的消息/ })).toBeNull();
  const rendered = [...document.querySelectorAll(".conversation-scroll .event")].map((el) => el.getAttribute("data-seq"));
  expect(rendered).toEqual(["0", "1", "2", "3", "4"]);
});

it("loads the target window on jump and continues from its last ordinal", async () => {
  vi.mocked(api.getSessionMessages)
    .mockResolvedValueOnce(page({
      messages: [message(18, "user", "较早的一条"), message(19, "user", "次近的一条"), message(20, "user", "较近的一条")],
      total: 4,
      tail_ordinal: 20,
      remaining: 3,
      next_before_ordinal: 17,
    }))
    .mockResolvedValueOnce(page({
      messages: [message(1, "user", "很久以前的提问"), message(2, "assistant", "当时的回答")],
      total: 4,
      tail_ordinal: 20,
      remaining: 0,
      next_before_ordinal: null,
    }))
    .mockResolvedValueOnce(page({
      messages: [message(3, "user", "接着往下")],
      total: 4,
      tail_ordinal: 20,
      remaining: 0,
      next_before_ordinal: 2,
    }));

  const container = await renderConversation([mark(1, "很久以前的提问")]);
  fireEvent.click(await screen.findByRole("button", { name: "很久以前的提问" }));
  await screen.findByText("当时的回答");

  expect(api.getSessionMessages).toHaveBeenLastCalledWith("me", {
    beforeOrdinal: 42,
    limit: expect.any(Number),
  });
  expect(screen.queryByText("较近的一条")).toBeNull();

  // 跳进中段之后，往下来到已加载范围的末尾就该接上更新的一页。
  const scroller = sizeScroller(container, 2000, 400, 1560);
  fireEvent.scroll(scroller);

  await screen.findByText("接着往下");
  expect(api.getSessionMessages).toHaveBeenLastCalledWith("me", {
    afterOrdinal: 2,
    limit: expect.any(Number),
  });
});

it("opens at the newest window with navigation marks and preserves the reader position on prepend", async () => {
  vi.mocked(api.getSessionMessages)
    .mockResolvedValueOnce(page({
      messages: [
        message(2, "user", "第二句"),
        message(3, "user", "第三句"),
        message(4, "user", "第四句"),
        message(5, "assistant", "第五句"),
      ],
      total: 4,
      tail_ordinal: 5,
      remaining: 2,
      next_before_ordinal: 1,
    }))
    .mockResolvedValueOnce(page({
      messages: [message(0, "assistant", "第零句"), message(1, "user", "第一句")],
      total: 4,
      tail_ordinal: 5,
      remaining: 0,
      next_before_ordinal: null,
    }));

  const container = await renderConversation([mark(1, "第一次提问"), mark(4, "第四句")]);
  await screen.findByText("第五句");
  expect(api.getSessionMessages).toHaveBeenCalledWith("me", { limit: expect.any(Number) });
  const ticks = container.querySelectorAll(".conversation-nav .nav-tick");
  expect(ticks).toHaveLength(2);
  expect(ticks[0].getAttribute("aria-label")).toBe("第一次提问");
  fireEvent.mouseMove(ticks[0]);
  expect(screen.getByText("第一次提问")).toBeTruthy();
  fireEvent.mouseLeave(ticks[0]);
  expect(screen.queryByText("第一次提问")).toBeNull();
  expect(container.querySelector(".turn-toggle")).toBeNull();
  const scroller = fakeRows(container);
  const topRowSeq = () => {
    const box = scroller.getBoundingClientRect();
    return [...scroller.querySelectorAll<HTMLElement>("[data-seq]")]
      .find((row) => row.getBoundingClientRect().bottom > box.top)?.dataset.seq;
  };
  expect(topRowSeq()).toBe("2");

  // 读者停在第二条上：向上翻页时它是视口最上方那条。
  scroller.scrollTop = 50;
  const offsetBefore = scroller.querySelector<HTMLElement>('[data-seq="3"]')!
    .getBoundingClientRect().top - scroller.getBoundingClientRect().top;

  fireEvent.click(screen.getByRole("button", { name: "加载更早的消息（还有 2 条）" }));
  await screen.findByText("第一句");
  fakeRows(container);

  // 上方的两条把内容撑高了 200px，视口跟着下移 200px：第三条仍在原来的偏移上，
  // 读数留在原地，而不是被顶到新内容的开头（那看起来就像「跳到更早的消息」）。
  const offsetAfter = scroller.querySelector<HTMLElement>('[data-seq="3"]')!
    .getBoundingClientRect().top - scroller.getBoundingClientRect().top;
  expect(scroller.scrollTop).toBe(250);
  expect(offsetAfter).toBe(offsetBefore);
  expect(topRowSeq()).toBe("2");
});

it("does not move the viewport when a newer page is appended below", async () => {
  vi.mocked(api.getSessionMessages)
    .mockResolvedValueOnce(page({
      messages: [message(4, "user", "第4句"), message(5, "assistant", "第5句"), message(6, "user", "第6句"), message(7, "assistant", "第7句"), message(8, "user", "第8句"), message(9, "assistant", "第9句")],
      total: 4,
      tail_ordinal: 10,
      remaining: 3,
      next_before_ordinal: 3,
    }))
    .mockResolvedValueOnce(page({
      messages: [message(10, "assistant", "第十句")],
      total: 4,
      tail_ordinal: 10,
      remaining: 3,
      next_before_ordinal: 3,
    }));

  const container = await renderConversation();
  await screen.findByText("第4句");
  const scroller = fakeRows(container);
  // 已经到了已加载范围的末尾（离底 50px），但离顶部还很远：这是「向下续读」。
  scroller.scrollTop = 400;
  fireEvent.scroll(scroller);

  await screen.findByText("第十句");
  expect(api.getSessionMessages).toHaveBeenLastCalledWith("me", {
    afterOrdinal: 9,
    limit: expect.any(Number),
  });
  // 追加在下方：首页没变，锚点那一关不会过，视口原地不动。
  expect(scroller.scrollTop).toBe(400);
});

it("waits for the scroll to settle before pulling an older page", async () => {
  vi.mocked(api.getSessionMessages).mockResolvedValue(page({
    messages: [message(2, "user", "第二句"), message(3, "user", "第三句"), message(4, "user", "第四句")],
    total: 3,
    tail_ordinal: 4,
    remaining: 2,
    next_before_ordinal: 1,
  }));

  const container = await renderConversation();
  await screen.findByText("第四句");
  const scroller = fakeRows(container);
  vi.mocked(api.getSessionMessages).mockClear();

  // 手势还在进行：连着几个滚动事件，期间一次都不该发请求——滑动中滚动位置归手势，
  // 这一帧写进去的位置补偿下一帧就被覆盖，正是「加载完跳到更早消息」的来路。
  for (const top of [200, 150, 100, 50, 0]) {
    scroller.scrollTop = top;
    fireEvent.scroll(scroller);
  }
  await new Promise((resolve) => setTimeout(resolve, 80));
  expect(api.getSessionMessages).not.toHaveBeenCalled();

  // 停稳之后才取那一页。
  await waitFor(() => expect(api.getSessionMessages).toHaveBeenCalledTimes(1), { timeout: 2000 });
  expect(api.getSessionMessages).toHaveBeenCalledWith("me", { beforeOrdinal: 1, limit: expect.any(Number) });
});

it("reloads from the tail when the conversation was rewritten", async () => {
  vi.mocked(api.getSessionMessages)
    .mockResolvedValueOnce(page({
      messages: [message(2, "user", "第二句"), message(3, "user", "第三句"), message(4, "user", "第四句")],
      total: 3,
      tail_ordinal: 4,
      remaining: 2,
      next_before_ordinal: 1,
    }))
    .mockResolvedValueOnce(page({
      messages: [message(1, "user", "旧会话的消息")],
      generation: 2,
      total: 1,
      tail_ordinal: 1,
      remaining: 0,
      next_before_ordinal: null,
    }))
    .mockResolvedValueOnce(page({
      messages: [message(9, "user", "改写后的唯一一条")],
      generation: 2,
      total: 1,
      tail_ordinal: 1,
      remaining: 0,
      next_before_ordinal: null,
    }));

  await renderConversation();

  fireEvent.click(await screen.findByRole("button", { name: "加载更早的消息（还有 2 条）" }));

  await screen.findByText("改写后的唯一一条");
  expect(api.getSessionMessages).toHaveBeenLastCalledWith("me", { limit: expect.any(Number) });
  expect(screen.queryByText("旧会话的消息")).toBeNull();
});

it("offers 跳到最新 only after the viewport left the newest message", async () => {
  vi.mocked(api.getSessionMessages).mockResolvedValue(page({
    messages: [message(1, "user", "唯一一条")],
    total: 1,
    tail_ordinal: 1,
    remaining: 0,
  }));

  const container = await renderConversation();
  await screen.findByText("唯一一条");
  const scroller = sizeScroller(container, 1000, 400, 0);
  const scrollTo = vi.fn();
  scroller.scrollTo = scrollTo;

  expect(screen.queryByRole("button", { name: /跳到最新/ })).toBeNull();

  scroller.scrollTop = 100;
  fireEvent.scroll(scroller);

  const jump = await screen.findByRole("button", { name: /跳到最新/ });
  fireEvent.click(jump);
  expect(scrollTo).toHaveBeenCalledWith({ top: 1000, behavior: "smooth" });
});

it("reports a failed read instead of showing an empty conversation", async () => {
  vi.mocked(api.getSessionMessages).mockRejectedValue(new Error("db locked"));

  await renderConversation();

  await screen.findByText(/读不到这个会话的消息/);
  expect(screen.queryByText(/还没有同步消息/)).toBeNull();
  await waitFor(() => expect(api.getSessionMessages).toHaveBeenCalledTimes(1));
  vi.mocked(api.getSessionMessages).mockResolvedValueOnce(page({
    messages: [message(1, "user", "重试后可读")], total: 1, tail_ordinal: 1,
  }));
  vi.mocked(api.getSessionUserMessageMarks).mockRejectedValueOnce(new Error("missing previews"));
  fireEvent.click(screen.getByRole("button", { name: "重试" }));
  expect(await screen.findByText("重试后可读")).toBeTruthy();
  expect(screen.queryByRole("navigation", { name: "用户消息" })).toBeNull();
});

it("shows the supplied title while session details are still loading", async () => {
  let resolveDetail: (val: any) => void;
  const detailPromise = new Promise((resolve) => {
    resolveDetail = resolve;
  });
  vi.mocked(api.getSessionDetail).mockReturnValue(detailPromise as any);
  vi.mocked(api.getSessionMessages).mockResolvedValue({
    messages: [message(1, "user", "你好")],
    generation: 1,
    next_before_ordinal: null,
    total: 10,
    remaining: 0,
    tail_ordinal: 1,
  });
  vi.mocked(api.getSessionUserMessageMarks).mockResolvedValue([]);

  render(
    <SessionConversationView
      sessionId="me"
      initialTitle="正在进行的任务"
      initialTool="codex"
      initialTotal={10}
      navigate={vi.fn()}
    />
  );

  // Before getSessionDetail resolves, show the supplied title.
  expect(screen.queryByText("会话消息")).toBeNull();
  expect(screen.getByText("正在进行的任务")).toBeDefined();

  // Now resolve
  resolveDetail!(detail(session("me")));
  await screen.findByText("你好");
});

it("does not flash empty state while messages are still loading, and shows empty state once loaded with 0 messages", async () => {
  let resolveMessages!: (val: any) => void;
  const messagesPromise = new Promise((resolve) => {
    resolveMessages = resolve;
  });
  vi.mocked(api.getSessionDetail).mockResolvedValue(detail(session("me")));
  vi.mocked(api.getSessionMessages).mockReturnValue(messagesPromise as any);
  vi.mocked(api.getSessionUserMessageMarks).mockResolvedValue([]);

  render(
    <SessionConversationView
      sessionId="me"
      initialTitle="测试会话"
      navigate={vi.fn()}
    />
  );

  // Still loading: empty message prompt MUST NOT be shown
  expect(screen.queryByText(/还没有同步消息/)).toBeNull();

  // Resolve with empty messages
  await act(async () => {
    resolveMessages({
      messages: [],
      generation: 1,
      next_before_ordinal: null,
      total: 0,
      remaining: 0,
      tail_ordinal: 0,
    });
  });

  // Now that it has genuinely loaded with 0 messages, empty state appears
  await screen.findByText(/发送消息，继续这段对话/);
});


it("does not replay a burst or follow it while the reader is reviewing earlier messages", async () => {
  const text = "阅读中的消息";
  const question = message(1, "user", text);
  vi.mocked(api.getSessionMessages).mockResolvedValue(page({ messages: [question], total: 1, tail_ordinal: 1 }));
  const container = await renderConversation();
  const scroll = sizeScroller(container, 3000, 400, 1000);
  fireEvent.scroll(scroll);
  vi.mocked(api.getSessionDetail).mockResolvedValue(detail({ ...session("me"), latest_message_seq: 4 }));
  vi.mocked(api.getSessionMessages).mockResolvedValue(page({ messages: [question, message(2, "assistant", "批量回复".repeat(200))], total: 2, tail_ordinal: 2 }));
  act(() => notifyDataChanged([]));
  await waitFor(() => expect(container.querySelector('[data-seq="2"] .body')?.textContent).toContain("批量回复"));
  expect(screen.queryByRole("button", { name: "立即显示完整消息" })).toBeNull();
  expect(scroll.scrollTop).toBe(1000);
  expect(screen.getByRole("button", { name: "跳到最新" }).textContent).toContain("有新消息");
});

it("reconciles identical queued messages once per new native record, even with overlapping updates", () => {
  const first = { text: "继续", time: 1, after: 4 };
  const second = { ...first, time: 2 };
  const page = [message(4, "user", first.text), message(5, "assistant", first.text), message(6, "user", first.text)];
  const pending = reconcileEchoes([first, second], page);
  expect(reconcileEchoes(pending, page)).toEqual([{ ...second, after: 6 }]);
  expect(reconcileEchoes(pending, [...page, message(7, "user", first.text)])).toEqual([]);
});

it("引用和附件独立展示，重新编辑追加到现有草稿，超限不覆盖原文", async () => {
  vi.mocked(api.getSessionMessages).mockResolvedValue(page({
    messages: [message(1, "user", "先复核"), message(2, "assistant", "第一行\n第二行")], total: 2, tail_ordinal: 2,
  }));
  await renderConversation();
  const input = await screen.findByRole("textbox", { name: "发送消息" });
  fireEvent.change(input, { target: { value: "手头草稿" } });
  fireEvent.click(screen.getByRole("button", { name: "引用到输入框" }));
  expect(input).toHaveProperty("value", "手头草稿");
  expect(screen.getByRole("button", { name: "查看引用 1" }).textContent).toContain("第一行\n第二行");
  expect(document.activeElement).toBe(input);
  fireEvent.click(screen.getByRole("button", { name: "重新编辑" }));
  expect(input).toHaveProperty("value", "手头草稿\n\n先复核");
  const files = ["/tmp/示例.ts", "C:\\My Project\\test.txt"];
  vi.mocked(open).mockResolvedValueOnce(files);
  fireEvent.click(screen.getByRole("button", { name: "添加附件" }));
  fireEvent.click(screen.getByRole("menuitem", { name: "添加文件" }));
  for (const [index, name] of ["示例.ts", "test.txt"].entries()) {
    expect((await screen.findByRole("button", { name: "查看路径 " + name })).title).toBe(files[index]);
    fireEvent.click(screen.getByRole("button", { name: "移除附件 " + name }));
  }
  expect(input).toHaveProperty("value", "手头草稿\n\n先复核");
  fireEvent.click(screen.getByRole("button", { name: "移除引用 1" }));
  const full = "字".repeat(5461);
  fireEvent.change(input, { target: { value: full } });
  fireEvent.click(screen.getByRole("button", { name: "重新编辑" }));
  expect(input).toHaveProperty("value", full);
  expect(screen.getByText("还可输入 1 字节")).toBeTruthy();
  expect(api.terminalSendMessage).not.toHaveBeenCalled();
  expect(api.historySendMessage).not.toHaveBeenCalled();
});

it("从正文选段引用时只插入已选部分，跨消息选择不提供引用", async () => {
  vi.mocked(api.getSessionMessages).mockResolvedValue(page({
    messages: [message(1, "user", "问题"), message(2, "assistant", "一条回答里的片段")], total: 2, tail_ordinal: 2,
  }));
  await renderConversation();
  const body = await screen.findByText("一条回答里的片段");
  const text = body.firstChild!;
  const selection = window.getSelection()!;
  const range = document.createRange();
  range.setStart(text, 2);
  range.setEnd(text, 4);
  range.getBoundingClientRect = () => new DOMRect(30, 60, 40, 20);
  selection.removeAllRanges();
  selection.addRange(range);
  fireEvent.mouseUp(body);
  fireEvent.click(screen.getByRole("button", { name: "引用所选文字" }));
  expect(screen.getByRole("textbox", { name: "发送消息" })).toHaveProperty("value", "");
  expect(screen.getByRole("button", { name: "查看引用 1" }).textContent).toBe("回答");
  range.setStart(screen.getByText("问题").firstChild!, 0);
  selection.removeAllRanges();
  selection.addRange(range);
  fireEvent.mouseUp(body);
  expect(screen.queryByRole("button", { name: "引用所选文字" })).toBeNull();
  selection.removeAllRanges();
});

it("切页只保存阅读锚点，历史改写后相同序号不能恢复到另一条消息", async () => {
  const messages = Array.from({ length: 10 }, (_, i) => message(100 + i, "user", "问题 " + i));
  const current = page({ messages, total: 109, tail_ordinal: 109 });
  vi.mocked(api.getSessionMessages).mockResolvedValue(current);
  const first = await renderConversation();
  const node = fakeRows(first);
  node.scrollTop = 318;
  fireEvent.scroll(node);
  cleanup();
  expect(viewState.get("conversation.me.position")).toMatchObject({ id: "m103", ordinal: 103, offset: -18, generation: 1 });
  vi.mocked(api.getSessionMessages).mockResolvedValueOnce({ ...current, generation: 2 })
    .mockResolvedValueOnce(page({ messages: [message(200, "assistant", "改写后的最新消息")], generation: 2, tail_ordinal: 200 }));
  await renderConversation();
  expect(api.getSessionMessages).toHaveBeenCalledWith("me", { beforeOrdinal: 144, limit: 120 });
  expect(await screen.findByText("改写后的最新消息")).toBeTruthy();
  expect(screen.queryByText("问题 3")).toBeNull();
});

it("提问目录可用键盘定位，组合输入和已处理的快捷键不打开搜索", async () => {
  vi.mocked(api.getSessionMessages).mockResolvedValue(page({
    messages: [message(1, "user", "开头"), message(2, "assistant", "回答"), message(3, "user", "最后一问")],
    total: 3, tail_ordinal: 3,
  }));
  const container = await renderConversation([mark(1, "开头"), mark(3, "最后一问")]);
  const node = fakeRows(container);
  node.scrollTop = 150;
  fireEvent.scroll(node);
  fireEvent.click(screen.getByRole("button", { name: "提问目录" }));
  const menu = screen.getByRole("menu", { name: "提问目录" });
  const rows = within(menu).getAllByRole("menuitem");
  expect(document.activeElement).toBe(rows[1]);
  fireEvent.keyDown(menu, { key: "Home" });
  expect(document.activeElement).toBe(rows[0]);
  fireEvent.click(rows[0]);
  expect(node.scrollTop).toBeLessThanOrEqual(0);
  expect(screen.queryByRole("menu")).toBeNull();
  fireEvent.keyDown(window, { key: "f", ctrlKey: true, isComposing: true });
  const handled = new KeyboardEvent("keydown", { key: "f", ctrlKey: true, cancelable: true });
  handled.preventDefault();
  fireEvent(window, handled);
  expect(screen.queryByRole("dialog")).toBeNull();
  fireEvent.keyDown(window, { key: "f", ctrlKey: true });
  expect(screen.getByRole("dialog", { name: "搜索当前会话" })).toBeTruthy();
});

it("点击聊天中项目位置才在当前项目文件栏解析，忽略 URL、网络路径和代码块", async () => {
  vi.mocked(api.getSessionDetail).mockResolvedValue(detail({
    ...session("me"), project_id: "demo", cwd: "/work",
  }));
  vi.mocked(api.getProjectFileRoots).mockResolvedValue({
    project: { id: "demo" }, workspace_paths: [{ id: "root", canonical_path: "/work", exists: true }],
  } as never);
  vi.mocked(api.listProjectFiles).mockResolvedValue({ entries: [], next_cursor: null });
  vi.mocked(api.locateProjectFile).mockResolvedValue([{ rootId: "root", path: ["demo.ts"] }]);
  vi.mocked(api.getProjectFileRevision).mockResolvedValue("rev");
  vi.mocked(api.readProjectFile).mockResolvedValue({
    revision: "rev", kind: "text", size: 12, truncated: false, text: "const value = 42;\nreturn value;",
  });
  const text = [
    "在 `demo.ts:2` 和 [源文件](src/hello%20world.ts#L1) 中。",
    "[链接](https://example.org/other.ts) `//server/share/other.ts` `obj.value`",
    "```sh\ncat demo.ts\n```",
  ].join("\n\n");
  vi.mocked(api.getSessionMessages).mockResolvedValue(page({
    messages: [message(1, "assistant", text)], total: 1, tail_ordinal: 1,
  }));
  vi.mocked(api.getSessionUserMessageMarks).mockResolvedValue([]);
  render(<SessionConversationView sessionId="me" navigate={vi.fn()} />);
  const target = await screen.findByRole("button", { name: "demo.ts:2" });
  expect(screen.getAllByTitle(/^在文件栏打开 /)).toHaveLength(2);
  expect(api.locateProjectFile).not.toHaveBeenCalled();
  expect(api.readProjectFile).not.toHaveBeenCalled();
  fireEvent.click(target);
  await waitFor(() => expect(api.locateProjectFile).toHaveBeenCalledWith("demo", "demo.ts", "/work"));
  await waitFor(() => expect(screen.getByRole("region", { name: "预览内容" }).textContent).toContain("return value;"));
  expect(screen.getByRole("button", { name: "第 2 行" }).getAttribute("aria-current")).toBe("location");
  fireEvent.click(screen.getByRole("button", { name: "源文件" }));
  await waitFor(() => expect(api.locateProjectFile).toHaveBeenLastCalledWith("demo", "src/hello world.ts", "/work"));
});

it("切回聊天只恢复正在阅读的中间回复，原文变化后不按旧序号误定位", async () => {
  const summary = (start: number) => ({ boundary_ordinal: start, boundary_ts: null, count: 2 });
  const messages = [
    message(1, "user", "第一问"), message(4, "assistant", "第一答", { turn: summary(1) }),
    message(5, "user", "第二问"), message(8, "assistant", "第二答", { turn: summary(5) }),
    message(9, "user", "第三问"), message(10, "assistant", "第三答"),
  ];
  vi.mocked(api.getSessionMessages).mockResolvedValue(page({ messages, total: 10, tail_ordinal: 10 }));
  vi.mocked(api.getSessionTurnIntermediates).mockImplementation(async (_, start) => ({
    messages: [1, 2].map(n => message(start + n, "assistant", "过程 " + (start + n),
      { sequence: 100 + start + n, turn_final: false })), truncated: false,
  }));
  const container = await renderConversation();
  for (const toggle of screen.getAllByRole("button", { name: "2 条中间回复" })) {
    await act(async () => { fireEvent.click(toggle); });
  }
  const scroller = fakeRows(container);
  scroller.scrollTop = 619;
  fireEvent.scroll(scroller);
  cleanup();
  const position = viewState.get("conversation.me.position");
  expect(position).toMatchObject({ id: "m7", ordinal: 7, turnEnd: 8, offset: -19 });
  expect(JSON.stringify(position)).not.toContain("过程");
  vi.mocked(api.getSessionTurnIntermediates).mockClear();
  await renderConversation();
  expect(screen.getByText("过程 7")).toBeTruthy();
  expect(screen.queryByText("过程 2")).toBeNull();
  expect(api.getSessionTurnIntermediates).toHaveBeenCalledTimes(1);
  expect(api.getSessionTurnIntermediates).toHaveBeenCalledWith("me", 5, 8);
  cleanup();
  viewState.set("conversation.me.position", position);
  vi.mocked(api.getSessionTurnIntermediates).mockResolvedValueOnce({
    messages: [message(7, "assistant", "替代内容", { id: "another" })], truncated: false,
  });
  await renderConversation();
  expect(screen.queryByText("替代内容")).toBeNull();
  expect(screen.getByText("第三答")).toBeTruthy();
});
