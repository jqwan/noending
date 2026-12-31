import { deferred } from "../../test/deferred";
import { clearReadResources } from "../../hooks/readResource";
import { removedTargets } from "../../app/removedTargets";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import SessionTerminalView, { resetLiveTerminalsForTests } from "./SessionTerminalView";
import { disposeTerminal, liveTerminals } from "./terminalCache";
import { api } from "../../api";
import { viewState } from "../../hooks/useViewState";
import { sessionPages, sessionTerminals } from "./sessionNavigation";
import type { TerminalBound, TerminalNotifications, TerminalOutput, TerminalSnapshot } from "../../types";
import { listen } from "@tauri-apps/api/event";
import { invoke } from "@tauri-apps/api/core";
import { renderToStaticMarkup } from "react-dom/server";
import Icon from "../../components/Icon";

// 终端子页的交互面全部在后端；这里覆盖进入即用的状态机：
// 直接 attach / 失败可重试 / 身份切换与 pending / 退出横幅。
vi.mock("../../api", () => ({
  api: {
    getSessionTerminalStates: vi.fn(async (ids: string[]) => Object.fromEntries(ids.map(id => [id, { available: true, reason: null }]))),
    listSessionSchedules: vi.fn(),
    listScheduleTemplates: vi.fn().mockResolvedValue([]),
    terminalList: vi.fn().mockResolvedValue([]),
    terminalNotifications: vi.fn(async (terminalId: string) => ({ terminal_id: terminalId, session_id: "s", queue_id: "q", active_terminal_id: null, phase: "manual", revision: 0, input_revision: 0, draft_revision: null, waiting: false, identity_revision: 0, managed: false, writing:false, error:null })),
    terminalSetManaged: vi.fn(),
    getPackageDetail: vi.fn(), listSkills: vi.fn(),
    mailboxList: vi.fn().mockResolvedValue({items:[],total:0,unread:0,next_cursor:null}), mailboxRemind: vi.fn(), terminalSendMessage: vi.fn(), mailboxEdit: vi.fn(),
    getToolStatus: vi.fn().mockResolvedValue({ codex: { terminal_cli: true } }),
    getSessionDetail: vi.fn().mockResolvedValue({
      session: { agent: "codex", source_kind: "codex", archived_at: null, title: "会话" },
      can_resume: true,
    }),
    getProjectFileRoots: vi.fn(),
    listProjectFiles: vi.fn().mockResolvedValue({ entries: [], next_cursor: null }),
    locateProjectFile: vi.fn(),
    readProjectFile: vi.fn(),
    getProjectFileRevision: vi.fn().mockResolvedValue("first"),
    renameSession: vi.fn(),
    terminalAttach: vi.fn(),
    terminalAcknowledgeOutput: vi.fn().mockResolvedValue(undefined),
    terminalReleaseOutput: vi.fn().mockResolvedValue(undefined),
    terminalInput: vi.fn().mockResolvedValue(undefined),
    terminalReconnect: vi.fn(),
    terminalClose: vi.fn(),
    terminalResize: vi.fn().mockResolvedValue(undefined),
    launchEmbeddedResume: vi.fn(),
    readClipboardForTerminal: vi.fn(),
  },
}));
const { eventHandlers } = vi.hoisted(() => ({
  eventHandlers: new Map<string, (e: unknown) => void>(),
}));
vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn((event: string, handler: (e: unknown) => void) => {
    eventHandlers.set(event, handler);
    return Promise.resolve(() => eventHandlers.delete(event));
  }),
}));
vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));
vi.mock("@tauri-apps/plugin-clipboard-manager", () => ({
  readText: vi.fn(),
  writeText: vi.fn().mockResolvedValue(undefined),
}));

const { FakeTerminal } = vi.hoisted(() => {
  class FakeTerminal {
    static last: FakeTerminal | null = null;
    written: (string | Uint8Array)[] = [];
    handlers: ((data: string) => void)[] = [];
    keyHandler: ((e: unknown) => boolean) | null = null;
    pasted: string[] = [];
    disposed = false;
    cols = 80;
    rows = 24;
    modes = { mouseTrackingMode: "none" };
    fileLine = "";
    fileProvider: import("@xterm/xterm").ILinkProvider | null = null;
    registerLinkProvider(provider: import("@xterm/xterm").ILinkProvider) {
      this.fileProvider = provider;
      return { dispose: () => { this.fileProvider = null; } };
    }
    buffer = { active: { type: "normal", getLine: (y: number) => y === 0 ? {
      isWrapped: false, length: this.fileLine.length, getCell: (x: number) => ({
        getWidth: () => 1, getChars: () => this.fileLine[x],
      }),
    } : undefined } };
    options: import("@xterm/xterm").ITerminalOptions = {};
    parser = {
      registerCsiHandler: () => ({ dispose() {} }),
      registerEscHandler: () => ({ dispose() {} }),
    };
    constructor(_opts?: unknown) {
      FakeTerminal.last = this;
    }
    loadAddon() {}
    input(data: string) { this.dataHandler(data); }
    refresh() {}
    focus() { this.textarea.focus(); }
    blur() { this.textarea.blur(); }
    clearTextureAtlas() {}
    open(container: HTMLElement) {
      container.appendChild(this.element);
      this.element.appendChild(this.textarea);
    }
    write(data: string | Uint8Array) {
      this.written.push(data);
    }
    onBinary() { return { dispose() {} }; }
    onData(handler: (data: string) => void) {
      this.handlers.push(handler);
      return { dispose: () => {} };
    }
    dataHandler(data: string) {
      this.handlers.forEach((h) => h(data));
    }
    attachCustomKeyEventHandler(handler: (e: unknown) => boolean) {
      FakeTerminal.last!.keyHandler = handler;
    }
    paste(text: string) {
      this.pasted.push(text);
      this.dataHandler(text);
    }
    hasSelection() {
      return false;
    }
    getSelection() {
      return "";
    }
    inputHandler: ((e: unknown) => void) | null = null;
    compositionStartHandler: (() => void) | null = null;
    compositionEndHandler: (() => void) | null = null;
    pasteHandler: ((e: unknown) => void) | null = null;
    textarea: HTMLTextAreaElement = (() => {
      const textarea = document.createElement("textarea");
      textarea.setAttribute("aria-label", "终端输入");
      const addEventListener = textarea.addEventListener.bind(textarea);
      textarea.addEventListener = ((type: string, handler: (e: unknown) => void, options?: boolean | AddEventListenerOptions) => {
        if (type === "paste") FakeTerminal.last!.pasteHandler = handler;
        if (type === "input") FakeTerminal.last!.inputHandler = handler;
        if (type === "compositionstart") FakeTerminal.last!.compositionStartHandler = handler as () => void;
        if (type === "compositionend") FakeTerminal.last!.compositionEndHandler = handler as () => void;
        addEventListener(type, handler, options);
      }) as typeof textarea.addEventListener;
      return textarea;
    })();
    captureInputHandler: ((e: unknown) => void) | null = null;
    element: HTMLElement = (() => {
      const el = document.createElement("div");
      const original = el.addEventListener.bind(el);
      el.addEventListener = ((type: string, handler: EventListenerOrEventListenerObject, opts?: boolean | AddEventListenerOptions) => {
        if (type === "compositionend") FakeTerminal.last!.compositionEndHandler = handler as () => void;
        if (type === "input") FakeTerminal.last!.captureInputHandler = handler as (e: unknown) => void;
        return original(type, handler, opts);
      }) as typeof el.addEventListener;
      return el;
    })();
    dispose() {
      this.disposed = true;
    }
  }
  return { FakeTerminal };
});
vi.mock("@xterm/xterm", () => ({ Terminal: FakeTerminal }));
vi.mock("@xterm/addon-fit", () => ({ FitAddon: class { activate() {} fit() {} dispose() {} } }));
vi.mock("@xterm/addon-webgl", () => ({ WebglAddon: class {
  activate() {}
  onContextLoss() { return { dispose() {} }; }
  dispose() {}
} }));

// jsdom 没有 ResizeObserver。
class FakeResizeObserver {
  static observed: { target: HTMLElement; notify: () => void }[] = [];
  constructor(private notify: () => void) {}
  observe(target: HTMLElement) { FakeResizeObserver.observed.push({ target, notify: this.notify }); }
  disconnect() {}
  unobserve() {}
}
(globalThis as { ResizeObserver?: unknown }).ResizeObserver = FakeResizeObserver;

const { toastMock } = vi.hoisted(() => ({ toastMock: vi.fn() }));
vi.mock("../../components/Toast", () => ({ showToast: toastMock }));

let restoreUserAgent: () => void;
const reconnected = { terminal_id: "t-new", launched_via: "embedded", command_line: "codex resume", note: "", };
beforeEach(() => {
  clearReadResources();
  localStorage.clear();
  Object.values(removedTargets).forEach(ids => ids.clear());
  const userAgent = vi.spyOn(navigator, "userAgent", "get").mockReturnValue("Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7)");
  restoreUserAgent = () => userAgent.mockRestore();
  sessionPages.clear(); sessionTerminals.clear(); viewState.clear();
  vi.mocked(invoke).mockResolvedValue([] as never);
  vi.mocked(api.terminalNotifications).mockReset().mockImplementation(async terminalId => ({ terminal_id: terminalId, session_id: "s1", queue_id: "q", active_terminal_id: null, phase: "manual", revision: 0, input_revision: 0, draft_revision: null, waiting: false, identity_revision: 1, managed: false, writing:false, error:null }));
  vi.mocked(api.mailboxList).mockReset().mockResolvedValue({ items: [], total: 0, unread: 0, next_cursor: null });
  vi.mocked(listen).mockReset().mockImplementation((event, handler) => {
    eventHandlers.set(event, handler as (e: unknown) => void);
    return Promise.resolve(() => {
      if (eventHandlers.get(event) === handler) eventHandlers.delete(event);
    });
  });
  vi.mocked(api.terminalList).mockReset().mockResolvedValue([snapshot({})]);
  vi.mocked(api.getSessionTerminalStates).mockReset().mockImplementation(async ids => Object.fromEntries(ids.map(id => [id, { available: true, reason: null }])));
  vi.mocked(api.listSessionSchedules).mockReset().mockResolvedValue([]);
  vi.mocked(api.terminalClose).mockReset();
  vi.mocked(api.terminalReconnect).mockReset().mockResolvedValue(reconnected);
  vi.mocked(api.getSessionDetail).mockReset().mockResolvedValue(detail("会话"));
});

afterEach(() => {
  cleanup();
  resetLiveTerminalsForTests();
  vi.clearAllMocks();
  restoreUserAgent();
  FakeTerminal.last = null;
  FakeResizeObserver.observed = [];
  delete document.documentElement.dataset.theme;
});

function snapshot(over: Partial<TerminalSnapshot>): TerminalSnapshot {
  return {
    terminal_id: "t-1",
    session_id: "s1",
    identity_revision: 1,
    agent: "codex",
    cwd: "/tmp/work",
    created_at: "2026-10-06T00:00:00Z",
    live: true,
    exit_code: null,
    session_title: null,
    scrollback: "",
    cols: 80,
    rows: 24,
    ...over,
    output_offset: over.output_offset ?? atob(over.scrollback ?? "").length,
  };
}

function detail(title: string): Awaited<ReturnType<typeof api.getSessionDetail>> {
  return { session: { agent: "codex", title }, can_resume: true } as never;
}

function pushIdentity(sessionId: string | null, revision: number, terminalId = "t-1") {
  const payload: TerminalBound = { terminal_id: terminalId, session_id: sessionId, identity_revision: revision };
  act(() => { eventHandlers.get("terminal-bound")?.({ payload }); });
}

function renderView(navigate?: ReturnType<typeof vi.fn>) {
  return render(
    <SessionTerminalView terminalId="t-1" navigate={navigate ?? vi.fn()} />,
  );
}

it("shows responsible tasks and active items beside the terminal mailbox", async () => {
  vi.mocked(invoke).mockResolvedValue([{
    task_id: "task-terminal", title: "终端任务", status: "active", role: "lead",
    items: [{ id: "terminal-item", title: "检查终端结果", status: "active", blocked: false,
      activity_status: null, dispatch_id: null }],
  }] as never);
  vi.mocked(api.terminalAttach).mockResolvedValue(snapshot({}));
  renderView();
  expect(await screen.findByRole("region", { name: "当前任务与事项" })).toBeTruthy();
  expect(screen.getByRole("region", { name: "信箱" })).toBeTruthy();
  expect(invoke).toHaveBeenCalledWith("session_task_work", { sessionId: "s1" });
});

it("restarts a running AgentTool in the same session only after confirmation", async () => {
  const pending = deferred<TerminalSnapshot>();
  const navigate = vi.fn();
  vi.mocked(api.terminalAttach).mockReturnValue(pending.promise);
  renderView(navigate);
  fireEvent.click(screen.getByRole("button", { name: "更多操作" }));
  const restart = screen.getByRole("menuitem", { name: "重启 运行工具" });
  expect(restart).toHaveProperty("disabled", true);
  await act(async () => { pending.resolve(snapshot({})); });

  fireEvent.click(restart);
  const dialog = screen.getByRole("dialog", { name: "重启 运行工具" });
  expect(within(dialog).getByText(/未发送的草稿可能丢失/)).toBeTruthy();
  fireEvent.click(within(dialog).getByRole("button", { name: "取消" }));
  expect(api.terminalReconnect).not.toHaveBeenCalled();
  expect(screen.queryByRole("dialog")).toBeNull();

  fireEvent.click(screen.getByRole("button", { name: "更多操作" }));
  fireEvent.click(screen.getByRole("menuitem", { name: "重启 运行工具" }));
  fireEvent.click(within(screen.getByRole("dialog")).getByRole("button", { name: "重启 运行工具" }));
  await waitFor(() => expect(navigate).toHaveBeenCalledWith(expect.objectContaining({ terminalId: "t-new", initialSessionId: "s1" })));
  expect(api.terminalReconnect).toHaveBeenCalledWith("t-1", "s1");
});

it("dismisses restart confirmation when the AgentTool switches native sessions", async () => {
  vi.mocked(api.terminalAttach).mockResolvedValue(snapshot({}));
  renderView();
  await screen.findByLabelText("终端 · 已连接");
  fireEvent.click(screen.getByRole("button", { name: "更多操作" }));
  fireEvent.click(screen.getByRole("menuitem", { name: "重启 运行工具" }));
  expect(screen.getByRole("dialog")).toBeTruthy();
  await act(async () => pushIdentity("s2", 2));
  expect(screen.queryByRole("dialog")).toBeNull();
  expect(api.terminalReconnect).not.toHaveBeenCalled();
});

it("preserves PTY dimensions while hidden and resizes again when shown", async () => {
  vi.mocked(api.terminalAttach).mockResolvedValue(snapshot({}));
  renderView();
  const terminalObservers = () => FakeResizeObserver.observed.filter(({ target }) => target.classList.contains("terminal-host"));
  await waitFor(() => expect(terminalObservers()).toHaveLength(1));
  const { target, notify } = terminalObservers()[0];
  let visible = false;
  Object.defineProperties(target, {
    clientWidth: { get: () => visible ? 800 : 0 },
    clientHeight: { get: () => visible ? 600 : 0 },
  });
  act(notify);
  expect(api.terminalResize).not.toHaveBeenCalled();
  visible = true;
  FakeTerminal.last!.cols = 100;
  act(notify);
  await waitFor(() => expect(api.terminalResize).toHaveBeenCalledWith("t-1", 100, 24));
  act(notify);
  await new Promise(resolve => requestAnimationFrame(resolve));
  expect(api.terminalResize).toHaveBeenCalledTimes(1);
});

it("updates a detached cached terminal's theme without restarting or replaying it", async () => {
  document.documentElement.dataset.theme = "light";
  vi.mocked(api.terminalAttach).mockResolvedValue(snapshot({ scrollback: btoa("saved output") }));
  const view = renderView();
  await waitFor(() => expect(FakeTerminal.last).not.toBeNull());
  const terminal = FakeTerminal.last!;
  expect(terminal.options.theme?.background).toBe("#ffffff");
  view.unmount();
  document.documentElement.dataset.theme = "dark";
  await waitFor(() => expect(terminal.options.theme?.background).toBe("#141413"));
  renderView();
  await screen.findByLabelText("终端 · 已连接");
  expect(FakeTerminal.last).toBe(terminal);
  expect(terminal.written).toHaveLength(1);
  expect(terminal.disposed).toBe(false);
  expect(api.terminalInput).not.toHaveBeenCalled();
  expect(api.terminalReconnect).not.toHaveBeenCalled();
});

it("keeps a cached terminal visible and its controls available while checking a fresh attachment", async () => {
  vi.mocked(api.terminalAttach).mockResolvedValue(snapshot({ session_title: null }));
  vi.mocked(api.getSessionDetail).mockResolvedValue(detail("保留终端"));
  const first = render(<SessionTerminalView terminalId="t-1" initialSessionId="s1" initialTitle="保留终端" navigate={vi.fn()} />);
  await screen.findByLabelText("终端 · 已连接");
  const terminal = FakeTerminal.last!;
  first.unmount();
  const pending = deferred<TerminalSnapshot>();
  vi.mocked(api.terminalAttach).mockReturnValue(pending.promise);
  renderView();
  expect(screen.getByRole("heading", { name: "保留终端" })).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: "更多操作" }));
  expect(screen.getByRole("menuitem", { name: "重启 运行工具" })).toHaveProperty("disabled", false);
  expect(screen.getByRole("menuitem", { name: "关闭终端" })).toHaveProperty("disabled", false);
  expect(screen.getByRole("button", { name: "终端 · 已连接" })).toBeTruthy();
  expect(FakeTerminal.last).toBe(terminal);
  const external = await screen.findByRole("menuitem", { name: "在外部终端中继续" });
  expect(external).toHaveProperty("disabled", true);
  await act(async () => { pending.resolve(snapshot({ session_title: "保留终端", live: false })); });
  await screen.findByLabelText("终端 · 已退出");
  expect(screen.getByRole("menuitem", { name: "移除终端" })).toBeTruthy();
  expect(external).toHaveProperty("disabled", false);
  expect(api.terminalReconnect).not.toHaveBeenCalled();
});

it("attaches by terminal ID, replays scrollback and forwards input", async () => {
  vi.mocked(api.terminalAttach).mockResolvedValue(snapshot({ scrollback: btoa("hello-pty") }));

  vi.mocked(api.getSessionDetail).mockResolvedValue(detail("已有身份"));
  renderView();
  await waitFor(() => expect(FakeTerminal.last).not.toBeNull());
  expect(screen.getByRole("button", { name: "会话详情" })).toHaveProperty("disabled", false);
  await screen.findByText("已有身份");
  expect(api.launchEmbeddedResume).not.toHaveBeenCalled();
  expect(
    new TextDecoder().decode(FakeTerminal.last!.written[0] as Uint8Array),
  ).toBe("hello-pty");

  FakeTerminal.last!.handlers.forEach((h) => h("q"));
  await waitFor(() => expect(api.terminalInput).toHaveBeenCalledWith("t-1", "q", undefined, 0));
});

it("opening a managed Windows terminal never sends historical queries back to the running tool", async () => {
  const platform = vi.spyOn(navigator, "platform", "get").mockReturnValue("Win32");
  const agent = vi.spyOn(navigator, "userAgent", "get").mockReturnValue("Mozilla/5.0 (Windows NT 10.0; Win64; x64)");
  vi.stubGlobal("matchMedia", () => Object.assign(new EventTarget(), { matches: false, addListener() {}, removeListener() {}}));
  const canvas = vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue(null);
  const { Terminal } = await vi.importActual<typeof import("@xterm/xterm")>("@xterm/xterm");
  const constructor = vi.spyOn(await import("@xterm/xterm"), "Terminal").mockImplementationOnce(options => new Terminal(options));
  document.documentElement.dataset.theme = "dark";
  const queries = "\x1b]10;?\x1b\\\x1b]11;?\x1b\\\x1b[6n\x1b[?996n";
  const initial = "working" + queries + "\x1b[c\x1b[?2031$p\x1b[?2004h";
  const managed = { ...await api.terminalNotifications("t-1"), managed: true };
  vi.mocked(api.terminalNotifications).mockResolvedValue(managed);
  vi.mocked(api.terminalAttach).mockResolvedValue(snapshot({ scrollback: btoa(initial) }));
  try {
    const page = renderView();
    await screen.findByRole("button", { name: "接管终端" });
    await waitFor(() => expect(api.terminalAcknowledgeOutput).toHaveBeenCalledWith("t-1", initial.length, expect.any(String)));
    const term = liveTerminals.get("t-1")!.term;
    expect(term.buffer.active.getLine(0)?.translateToString(true)).toBe("working");
    expect(term.modes.bracketedPasteMode).toBe(true);
    expect(api.terminalInput).not.toHaveBeenCalled();
    act(() => eventHandlers.get("terminal-output://t-1")!({
      payload: { offset: initial.length, data: btoa(queries) },
    }));
    await waitFor(() => expect(api.terminalAcknowledgeOutput).toHaveBeenCalledWith("t-1", initial.length + queries.length, expect.any(String)));
    expect(vi.mocked(api.terminalInput).mock.calls.map(call => call[1])).toEqual([
      expect.stringMatching(/^\x1b\]10;rgb:/), expect.stringMatching(/^\x1b\]11;rgb:/),
      "\x1b[1;8R", "\x1b[?997;1n",
    ]);
    page.unmount();
  } finally {
    constructor.mockRestore();
    agent.mockRestore();
    platform.mockRestore();
    canvas.mockRestore();
    vi.unstubAllGlobals();
  }
});

it("retains output and exit events emitted while the attach snapshot is in flight", async () => {
  const attach = deferred<TerminalSnapshot>();
  vi.mocked(api.terminalAttach).mockReturnValueOnce(attach.promise);
  renderView();
  await waitFor(() => expect(api.terminalAttach).toHaveBeenCalledWith("t-1"));
  await act(async () => {
    const output: TerminalOutput = { offset: 9, data: btoa("ready") };
    eventHandlers.get("terminal-output://t-1")!({ payload: output });
    eventHandlers.get("terminal-exit://t-1")!({ payload: { exit_code: 1 } });
    attach.resolve(snapshot({ scrollback: btoa("startup: "), live: true }));
  });
  await waitFor(() => expect(FakeTerminal.last).not.toBeNull());
  expect(FakeTerminal.last!.written.map(data =>
    typeof data === "string" ? data : new TextDecoder().decode(data),
  ).join("")).toBe("startup: ready");
  expect(screen.getByText(/AgentTool 已退出/)).toBeTruthy();
});

it("an attach failure shows the message with a retry", async () => {
  vi.mocked(api.terminalAttach).mockReset().mockRejectedValueOnce(new Error("终端不存在或已随应用重启失效")).mockResolvedValue(snapshot({ scrollback: btoa("retried output") }));

  renderView();
  await screen.findByText(/内嵌终端不可用/);
  expect(screen.getByText(/终端不存在或已随应用重启失效/)).toBeTruthy();
  fireEvent.click(screen.getByText("重试"));
  await waitFor(() => expect(FakeTerminal.last).not.toBeNull());
  expect(api.terminalAttach).toHaveBeenCalledTimes(2);
  expect(new TextDecoder().decode(FakeTerminal.last!.written[0] as Uint8Array)).toBe("retried output");
  expect(screen.queryByText(/内嵌终端不可用/)).toBeNull();
});

it("allows taking over a managed terminal before login and first binding", async () => {
  const current = await api.terminalNotifications("t-1");
  vi.mocked(api.terminalAttach).mockResolvedValue(snapshot({ session_id: null }));
  vi.mocked(api.terminalNotifications).mockResolvedValue({ ...current, session_id: null, managed: true });
  vi.mocked(api.terminalSetManaged).mockResolvedValueOnce({ ...current, session_id: null, managed: false, revision: 2, input_revision: 1 });
  renderView();
  const button = await screen.findByRole("button", { name: "接管终端" });
  await waitFor(() => expect(button).toHaveProperty("disabled", false));
  fireEvent.click(button);
  await waitFor(() => expect(api.terminalSetManaged).toHaveBeenCalledWith("t-1", 1, false));
});

it("an unbound terminal keeps the session-detail entry disabled; binding lights it up", async () => {
  const navigate = vi.fn();
  vi.mocked(api.terminalAttach).mockResolvedValue(snapshot({ session_id: null }));
  vi.mocked(api.getSessionDetail).mockResolvedValue({
    session: { agent: "codex", source_kind: "codex", archived_at: null, title: "页面匹配的会话" },
    messages: [],
    workspace_path: null,
    source_status: "available",
    can_resume: true,
  } as never);

  renderView(navigate);
  await waitFor(() => expect(FakeTerminal.last).not.toBeNull());
  const entry = screen.getByRole("button", { name: "会话详情" }) as HTMLButtonElement;
  expect(entry.disabled).toBe(true);
  expect(screen.getByRole("heading", { name: "新会话" })).toBeTruthy();

  // 注册表 bind() 的广播：事件一到入口即亮，标题换成会话本名（无轮询）。
  pushIdentity("s9", 2);
  await waitFor(() => expect(entry.disabled).toBe(false));
  await waitFor(() => expect(screen.getByText("页面匹配的会话")).toBeTruthy());
  expect(api.launchEmbeddedResume).not.toHaveBeenCalled();
  expect(navigate).not.toHaveBeenCalled();
  fireEvent.click(entry);
  expect(navigate).toHaveBeenCalledWith(expect.objectContaining({ view: "session", sessionId: "s9", initialTitle: "页面匹配的会话", initialTool: "codex" }));
});

it("reconnects an exited terminal and navigates to the new PTY", async () => {
  vi.mocked(api.terminalAttach).mockResolvedValue(snapshot({ live: false, exit_code: 0 }));
  vi.mocked(api.terminalList).mockResolvedValue([snapshot({ live: false, exit_code: 0 })]);
  const navigate = vi.fn();
  renderView(navigate);
  await screen.findByText(/AgentTool 已退出/);
  const old = FakeTerminal.last!;
  fireEvent.click(screen.getByRole("button", { name: "终端 · 已退出" }));
  await waitFor(() => expect(navigate).toHaveBeenCalledWith(expect.objectContaining({ view: "terminal", terminalId: "t-new", initialSessionId: "s1", initialTool: "codex" })));
  expect(api.terminalReconnect).toHaveBeenCalledWith("t-1", "s1");
  expect(old.disposed).toBe(true);
});

it("retains a read-only exit snapshot until manual removal disposes it", async () => {
  vi.mocked(api.terminalAttach).mockResolvedValue(snapshot({ live: false, exit_code: 7, scrollback: btoa("done") }));
  vi.mocked(api.terminalList).mockResolvedValue([snapshot({ live: false, exit_code: 7 })]);
  const view = renderView();
  await screen.findByText(/AgentTool 已退出/);
  expect(screen.getByText(/退出码 7/)).toBeTruthy();
  await waitFor(() => expect(screen.getByRole("textbox", { name: "终端输入" })).toHaveProperty("readOnly", true));
  FakeTerminal.last!.focus();
  expect(document.activeElement).not.toBe(FakeTerminal.last!.textarea);
  const old = FakeTerminal.last!;
  view.unmount();
  expect(old.disposed).toBe(false);
  renderView();
  await screen.findByText(/AgentTool 已退出/);
  expect(FakeTerminal.last).toBe(old);
  disposeTerminal("t-1");
  await act(async () => {});
  expect(old.disposed).toBe(true);
  expect(liveTerminals.has("t-1")).toBe(false);
  expect(eventHandlers.has("terminal-output://t-1")).toBe(false);
  expect(eventHandlers.has("terminal-exit://t-1")).toBe(false);
});

it("continues an exited session directly from the toolbar and allows retry after failure", async () => {
  const pending = deferred<Awaited<ReturnType<typeof api.terminalReconnect>>>();
  vi.mocked(api.terminalAttach).mockResolvedValue(snapshot({ live: false }));
  vi.mocked(api.terminalList).mockResolvedValue([snapshot({ live: false })]);
  vi.mocked(api.terminalReconnect).mockReturnValueOnce(pending.promise).mockResolvedValueOnce(reconnected);
  const navigate = vi.fn();
  renderView(navigate);
  await screen.findByText(/AgentTool 已退出/);
  const old = FakeTerminal.last!;

  // 1. Initial click enters busy state and prevents double clicks
  fireEvent.click(screen.getByRole("button", { name: "继续会话" }));
  const busy = screen.getByRole("button", { name: "正在继续会话" }) as HTMLButtonElement;
  expect(busy.getAttribute("aria-busy")).toBe("true");
  expect(busy.disabled).toBe(true);
  fireEvent.click(busy);
  await waitFor(() => expect(api.terminalReconnect).toHaveBeenCalledTimes(1));
  fireEvent.click(screen.getByRole("button", { name: "更多操作" }));
  expect(screen.getByRole<HTMLButtonElement>("menuitem", { name: "移除终端" }).disabled).toBe(true);

  // 2. Failure retains terminal output and keeps button retryable
  await act(async () => pending.reject(new Error("spawn failed")));
  await waitFor(() => expect(toastMock).toHaveBeenCalledWith(expect.stringContaining("spawn failed")));
  expect(navigate).not.toHaveBeenCalled();
  expect(old.disposed).toBe(false);

  // 3. Retry succeeds and navigates
  const retryBtn = screen.getByRole("button", { name: "继续会话" }) as HTMLButtonElement;
  expect(retryBtn.disabled).toBe(false);
  fireEvent.click(retryBtn);
  await waitFor(() => expect(navigate).toHaveBeenCalledWith(expect.objectContaining({ view: "terminal", terminalId: "t-new", initialSessionId: "s1", initialTool: "codex" })));
});

it("uses a running terminal of the same session when continuing from an exited one", async () => {
  const exited = snapshot({ live: false });
  vi.mocked(api.terminalAttach).mockResolvedValue(exited);
  vi.mocked(api.terminalList).mockResolvedValue([exited, snapshot({ terminal_id: "t-running" })]);
  const navigate = vi.fn();
  renderView(navigate);
  fireEvent.click(await screen.findByRole("button", { name: "继续会话" }));
  await waitFor(() => expect(navigate).toHaveBeenCalledWith(expect.objectContaining({ terminalId: "t-running" })));
  expect(api.terminalReconnect).not.toHaveBeenCalled();
});

it("disables reconnect until the terminal has a verified Session", async () => {
  vi.mocked(api.terminalAttach).mockResolvedValue(snapshot({ session_id: null, live: false }));
  renderView();
  await waitFor(() => expect(FakeTerminal.last).not.toBeNull());
  const reconnect = screen.getByRole("button", { name: "终端 · 已退出" }) as HTMLButtonElement;
  const recovery = screen.getByRole("button", { name: "继续会话" });
  expect(reconnect.disabled).toBe(true);
  expect(recovery).toHaveProperty("disabled", true);
  fireEvent.click(reconnect);
  expect(api.terminalReconnect).not.toHaveBeenCalled();
  vi.mocked(api.terminalList).mockResolvedValue([snapshot({ session_id: "session-b", live: false, identity_revision: 2 })]);
  await act(async () => pushIdentity("session-b", 2));
  await waitFor(() => expect(reconnect.disabled).toBe(false));
  expect(recovery).toHaveProperty("disabled", false);
});

it("does not navigate away from another page if reconnection finishes after unmount", async () => {
  const pending = deferred<Awaited<ReturnType<typeof api.terminalReconnect>>>();
  vi.mocked(api.terminalAttach).mockResolvedValue(snapshot({ live: false }));
  vi.mocked(api.terminalList).mockResolvedValue([snapshot({ live: false })]);
  vi.mocked(api.terminalReconnect).mockReturnValue(pending.promise);
  const navigate = vi.fn();
  const view = renderView(navigate);
  await screen.findByText(/AgentTool 已退出/);
  fireEvent.click(screen.getByRole("button", { name: "终端 · 已退出" }));
  view.unmount();
  await act(async () => pending.resolve(reconnected));
  expect(navigate).not.toHaveBeenCalled();
});

it("the route seed renders the final header on the first frame — no 新会话 flash", async () => {
  // attach 故意挂起不返回：种子必须独立于它成立（会话页跳转的防闪契约）。
  const attach = deferred<TerminalSnapshot>();
  vi.mocked(api.terminalAttach).mockReturnValue(attach.promise);
  vi.mocked(api.getSessionDetail).mockReturnValue(new Promise(() => {}));
  const navigate = vi.fn();

  render(
    <SessionTerminalView
      terminalId="t-1"
      initialTitle="修复布局"
      initialTool="codex"
      initialSessionId="s1"
      navigate={navigate}
    />,
  );
  // 同步首帧：标题就是会话本名，入口已可点。
  expect(screen.getByText("修复布局")).toBeTruthy();
  const entry = screen.getByRole("button", { name: "会话详情" }) as HTMLButtonElement;
  expect(entry.disabled).toBe(false);
  expect(screen.queryByText("新会话")).toBeNull();
  await act(async () => attach.resolve(snapshot({ session_id: "s1", session_title: null })));
  expect(screen.getByRole("heading", { level: 1 }).textContent).toBe("修复布局");
});

it("opens output locations in the bound project on each mount, and removes them when the terminal unbinds", async () => {
  vi.mocked(api.terminalAttach).mockResolvedValue(snapshot({}));
  vi.mocked(api.getSessionDetail).mockResolvedValue({ ...detail("报错会话"),
    workspace_path: { project_id: "diagnostics", canonical_path: "/tmp/work" },
  } as never);
  vi.mocked(api.getProjectFileRoots).mockResolvedValue({ project: { id: "diagnostics" },
    workspace_paths: [{ id: "root", canonical_path: "/tmp/work", exists: true }],
  } as never);
  vi.mocked(api.locateProjectFile).mockImplementation(async (_project, path) => [{ rootId: "root", path: [path] }]);
  vi.mocked(api.readProjectFile).mockImplementation(async (_project, _root, path) => ({
    revision: "first", kind: "text", size: 7, truncated: false, text: path[0] + " marker",
  }));
  const openDiagnostic = async (name: string) => {
    const terminal = FakeTerminal.last!;
    terminal.fileLine = name + ":1";
    const links = await new Promise<import("@xterm/xterm").ILink[] | undefined>(done =>
      terminal.fileProvider!.provideLinks(1, done));
    const link = links![0];
    await act(async () => link.activate(new MouseEvent("click", { metaKey: true }), link.text));
    expect(api.locateProjectFile).toHaveBeenCalledWith("diagnostics", name, "/tmp/work");
    await waitFor(() => expect(screen.getByRole("region", { name: "预览内容" }).textContent).toContain(name + " marker"));
  };
  const view = renderView();
  await screen.findByRole("button", { name: "文件" });
  const original = FakeTerminal.last!;
  expect(screen.queryByRole("textbox", { name: "发送消息" })).toBeNull();
  original.focus();
  const leaveTerminal = new KeyboardEvent("keydown", { key: "F6", cancelable: true });
  expect(original.keyHandler!(leaveTerminal)).toBe(false);
  expect(document.activeElement?.closest(".page-head")).toBeTruthy();
  original.focus();
  await openDiagnostic("first.ts");
  act(() => eventHandlers.get("terminal-output://t-1")!({ payload: { offset: 0, data: btoa("still-streaming") } }));
  expect(original.written.some(chunk => new TextDecoder().decode(chunk as Uint8Array) === "still-streaming")).toBe(true);
  fireEvent.keyDown(screen.getByRole("region", { name: "预览内容" }), { key: "Escape" });
  expect(document.activeElement).toBe(original.textarea);
  view.unmount();
  expect(original.fileProvider).toBeNull();
  vi.mocked(api.terminalNotifications).mockResolvedValue({ ...await api.terminalNotifications("t-1"), managed: true, input_revision: 1 });
  renderView();
  await waitFor(() => expect(original.fileProvider).toBeTruthy());
  const composer = await screen.findByRole("textbox", { name: "发送消息" });
  fireEvent.change(composer, { target: { value: "待发草稿" } });
  await openDiagnostic("second.ts");
  expect(screen.getByRole("textbox", { name: "发送消息" })).toBe(composer);
  expect(composer).toHaveProperty("value", "待发草稿");
  expect(FakeTerminal.last).toBe(original);
  act(() => pushIdentity(null, 2));
  await waitFor(() => expect(screen.queryByRole("button", { name: "文件" })).toBeNull());
  expect(original.fileProvider).toBeNull();
});

it("托管终端按绑定会话查技能，模板插入草稿后再回车才发送", async () => {
  vi.mocked(api.terminalAttach).mockResolvedValue(snapshot({}));
  vi.mocked(api.terminalNotifications).mockResolvedValue({ ...await api.terminalNotifications("t-1"), managed: true });
  const data = detail("已绑定");
  vi.mocked(api.getSessionDetail).mockResolvedValue({
    ...data, session: { ...data.session, id: "s1", project_id: "project", workspace_path_id: "cwd" },
  });
  vi.mocked(api.listSkills).mockResolvedValue({ locations: [], resources: [], warnings: [] });
  vi.mocked(api.getPackageDetail).mockResolvedValue(null);
  vi.mocked(api.listScheduleTemplates).mockResolvedValueOnce([
    { id: "t", definition: { name: "总结", description: "总结工作", frequency: null } },
  ]);
  renderView();
  await screen.findByText("已绑定");
  const input = await screen.findByRole("textbox", { name: "发送消息" });
  fireEvent.change(input, { target: { value: "/总" } });
  await screen.findByRole("option", { name: /总结/ });
  expect(api.listSkills).toHaveBeenCalledWith({ project_id: "project", workspace_path_id: "cwd" });
  fireEvent.keyDown(input, { key: "Enter" });
  expect(input).toHaveProperty("value", "总结工作");
  expect(api.terminalSendMessage).not.toHaveBeenCalled();
  fireEvent.change(input, { target: { value: "总结本轮工作" } });
  fireEvent.keyDown(input, { key: "Enter" });
  await waitFor(() => expect(api.terminalSendMessage).toHaveBeenCalledWith("t-1", 1, "总结本轮工作", "queue"));
});

it("waits for identity, output and exit subscriptions before attaching", async () => {
  const events = ["terminal-bound", "terminal-output://t-1", "terminal-exit://t-1"];
  const subscriptions = new Map(events.map(event => [event, deferred<void>()]));
  const register = vi.mocked(listen).getMockImplementation()!;
  vi.mocked(listen).mockImplementation((event, handler) =>
    (subscriptions.get(event)?.promise ?? Promise.resolve()).then(() => register(event, handler)),
  );
  vi.mocked(api.terminalAttach).mockResolvedValue(snapshot({ session_title: "当前会话" }));
  renderView();
  expect(api.terminalAttach).not.toHaveBeenCalled();
  for (const event of events.slice(0, -1)) {
    await act(async () => { subscriptions.get(event)!.resolve(); });
    expect(api.terminalAttach).not.toHaveBeenCalled();
  }
  await act(async () => { subscriptions.get(events[events.length - 1])!.resolve(); });
  await waitFor(() => expect(api.terminalAttach).toHaveBeenCalledWith("t-1"));
});

it("uses the confirmed native title and drops rename when the terminal switches sessions", async () => {
  vi.mocked(api.terminalAttach).mockResolvedValue(snapshot({ session_id: "a", session_title: "旧名称" }));
  vi.mocked(api.getSessionDetail).mockResolvedValueOnce({ ...detail("旧名称"), can_rename: true });
  renderView();
  await screen.findByText("旧名称");
  const more = screen.getByRole("button", { name: "更多操作" });
  fireEvent.click(more);
  fireEvent.click(await screen.findByRole("menuitem", { name: "重命名" }));
  const result = deferred<ReturnType<typeof detail>>();
  vi.mocked(api.getSessionDetail).mockReturnValueOnce(result.promise);
  fireEvent.change(screen.getByRole("textbox", { name: "会话名称" }), { target: { value: "改名请求" } });
  await act(async () => { fireEvent.click(screen.getByRole("button", { name: "保存" })); });
  expect(api.renameSession).toHaveBeenCalledWith("a", "改名请求");
  screen.getByRole("heading", { name: "旧名称" });
  await act(async () => result.resolve({ ...detail("原生名称"), can_rename: true }));
  screen.getByRole("heading", { name: "原生名称" });
  vi.mocked(api.getSessionDetail).mockResolvedValueOnce({ ...detail("原生端再次改名"), can_rename: true });
  await act(async () => { window.dispatchEvent(new CustomEvent("noending:sync")); });
  screen.getByRole("heading", { name: "原生端再次改名" });
  fireEvent.click(more);
  fireEvent.click(screen.getByRole("menuitem", { name: "重命名" }));
  pushIdentity("b", 2);
  await screen.findByRole("heading", { name: "会话" });
  expect(screen.queryByRole("dialog")).toBeNull();
  fireEvent.click(more);
  screen.getByRole("menuitem", { name: "关闭终端" });
  expect(screen.queryByRole("menuitem", { name: "重命名" })).toBeNull();
});

it("follows A to B without rebuilding the terminal and ignores old or duplicate events", async () => {
  const navigate = vi.fn();
  const pendingB = deferred<Awaited<ReturnType<typeof api.getSessionDetail>>>();
  vi.mocked(api.terminalAttach).mockResolvedValue(snapshot({ session_id: "a", session_title: "任务 A" }));
  vi.mocked(api.getSessionDetail).mockReturnValue(pendingB.promise);
  renderView(navigate);
  await screen.findByText("任务 A");
  const term = FakeTerminal.last!;
  const writes = term.written.length;

  pushIdentity("b", 2);
  expect(screen.queryByText("任务 A")).toBeNull();
  expect(screen.getByRole("heading", { level: 1 }).textContent).toBe("");
  fireEvent.click(screen.getByRole("button", { name: "会话详情" }));
  expect(navigate).toHaveBeenCalledWith(expect.objectContaining({ view: "session", sessionId: "b", initialTool: "codex" }));
  await act(async () => { pendingB.resolve(detail("任务 B")); });
  expect(screen.getByText("任务 B")).toBeTruthy();

  pushIdentity("a", 1);
  pushIdentity("b", 2);
  pushIdentity("other", 99, "another-terminal");
  expect(screen.getByText("任务 B")).toBeTruthy();
  expect(FakeTerminal.last).toBe(term);
  expect(term.written.length).toBe(writes);
  expect(api.terminalAttach).toHaveBeenCalledTimes(1);
  expect(api.launchEmbeddedResume).not.toHaveBeenCalled();
});

it("updates the title, detail target and sidebar schedules when the native session changes", async () => {
  vi.mocked(api.terminalAttach).mockResolvedValue(snapshot({ session_id: "a", session_title: "旧会话" }));
  vi.mocked(api.listSessionSchedules).mockImplementation(async sessionId => [{
    id: `schedule-${sessionId}`,
    definition: { name: `指令 ${sessionId}`, description: "检查进度", frequency: { kind: "interval", minutes: 30 } },
    next_at: null, last_at: null, last_result: null, finished: false,
  }]);
  const navigate = vi.fn();
  renderView(navigate);
  await screen.findByText("旧会话");
  const term = FakeTerminal.last!;
  const sidebar = within(screen.getByRole("complementary", { name: "终端详情栏" }));
  const schedules = within(sidebar.getByRole("region", { name: "指令" }));
  fireEvent.click(await schedules.findByRole("button", { name: /^指令 a/ }));
  expect(screen.getByRole("dialog", { name: "编辑指令" })).toBeTruthy();

  pushIdentity(null, 2);
  expect(screen.queryByText("旧会话")).toBeNull();
  expect(sidebar.queryByRole("region", { name: "指令" })).toBeNull();
  expect(screen.queryByRole("dialog", { name: "编辑指令" })).toBeNull();
  expect(screen.getByRole("heading", { name: "新会话" })).toBeTruthy();
  const entry = screen.getByRole("button", { name: "会话详情" }) as HTMLButtonElement;
  expect(entry.disabled).toBe(true);
  fireEvent.click(entry);
  expect(navigate).not.toHaveBeenCalled();
  pushIdentity("a", 1);
  expect(entry.disabled).toBe(true);
  expect(FakeTerminal.last).toBe(term);

  pushIdentity("b", 3);
  expect(await sidebar.findByRole("button", { name: /^指令 b/ })).toBeTruthy();
  expect(sidebar.queryByRole("button", { name: /^指令 a/ })).toBeNull();
  await waitFor(() => expect(entry.disabled).toBe(false));
  fireEvent.click(entry);
  expect(navigate).toHaveBeenCalledWith(expect.objectContaining({ view: "session", sessionId: "b", initialTool: "codex" }));
});

it("does not let a late attach snapshot replace a newer pending identity", async () => {
  const attach = deferred<TerminalSnapshot>();
  vi.mocked(api.terminalAttach).mockReturnValue(attach.promise);
  render(<SessionTerminalView terminalId="t-1" initialTitle="路由旧标题" initialSessionId="a" navigate={vi.fn()} />);
  await waitFor(() => expect(api.terminalAttach).toHaveBeenCalled());
  pushIdentity(null, 3);
  expect(screen.queryByText("路由旧标题")).toBeNull();

  await act(async () => { attach.resolve(snapshot({ session_id: "a", identity_revision: 2, session_title: "旧快照" })); });
  await waitFor(() => expect(FakeTerminal.last).not.toBeNull());
  expect(screen.queryByText("旧快照")).toBeNull();
  expect((screen.getByRole("button", { name: "会话详情" }) as HTMLButtonElement).disabled).toBe(true);
  expect(api.getSessionDetail).not.toHaveBeenCalled();
});

it("authoritative unbound snapshots replace route seeds", async () => {
  vi.mocked(api.terminalAttach).mockResolvedValue(snapshot({ session_id: null, identity_revision: 0 }));
  render(<SessionTerminalView terminalId="t-1" initialTitle="路由旧标题" initialSessionId="a" navigate={vi.fn()} />);
  await waitFor(() => expect(FakeTerminal.last).not.toBeNull());
  expect(screen.queryByText("路由旧标题")).toBeNull();
  expect((screen.getByRole("button", { name: "会话详情" }) as HTMLButtonElement).disabled).toBe(true);
});

it("ignores stale detail responses even after A to B to A", async () => {
  const oldA = deferred<Awaited<ReturnType<typeof api.getSessionDetail>>>();
  const oldB = deferred<Awaited<ReturnType<typeof api.getSessionDetail>>>();
  const currentA = deferred<Awaited<ReturnType<typeof api.getSessionDetail>>>();
  vi.mocked(api.getSessionDetail).mockReturnValueOnce(oldA.promise).mockReturnValueOnce(oldB.promise).mockReturnValueOnce(currentA.promise);
  vi.mocked(api.terminalAttach).mockResolvedValue(snapshot({ session_id: "a" }));
  renderView();
  await waitFor(() => expect(api.getSessionDetail).toHaveBeenCalledWith("a"));
  pushIdentity("b", 2);
  await waitFor(() => expect(api.getSessionDetail).toHaveBeenCalledWith("b"));
  pushIdentity("a", 3);
  await waitFor(() => expect(api.getSessionDetail).toHaveBeenCalledTimes(3));
  await act(async () => { currentA.resolve(detail("当前 A")); });
  expect(screen.getByText("当前 A")).toBeTruthy();
  await act(async () => { oldA.resolve(detail("过时 A")); oldB.resolve(detail("过时 B")); });
  expect(screen.getByText("当前 A")).toBeTruthy();
  expect(screen.queryByText("过时 A")).toBeNull();
  expect(screen.queryByText("过时 B")).toBeNull();
});

it("keeps details disabled when an old title request resolves during pending", async () => {
  const oldDetail = deferred<Awaited<ReturnType<typeof api.getSessionDetail>>>();
  vi.mocked(api.getSessionDetail).mockReturnValue(oldDetail.promise);
  vi.mocked(api.terminalAttach).mockResolvedValue(snapshot({ session_id: "a" }));
  renderView();
  await waitFor(() => expect(api.getSessionDetail).toHaveBeenCalledWith("a"));
  pushIdentity(null, 2);
  await act(async () => { oldDetail.resolve(detail("迟到的旧标题")); });
  expect(screen.queryByText("迟到的旧标题")).toBeNull();
  expect(screen.getByRole("heading", { name: "新会话" })).toBeTruthy();
  expect((screen.getByRole("button", { name: "会话详情" }) as HTMLButtonElement).disabled).toBe(true);
});
it("delivers clipboard text once on supported paste shortcuts", async () => {
  vi.mocked(api.terminalAttach).mockResolvedValue(snapshot({}));
  vi.mocked(api.readClipboardForTerminal).mockResolvedValue("pasted text");
  vi.mocked(api.terminalInput).mockClear();

  renderView();
  await waitFor(() => expect(FakeTerminal.last!.keyHandler).not.toBeNull());
  const term = FakeTerminal.last!;
  expect(term.keyHandler!({ type: "keydown", metaKey: true, key: "v", preventDefault: () => {} })).toBe(false);
  await waitFor(() => expect(api.terminalInput).toHaveBeenCalledWith("t-1", "pasted text", undefined, 0));
  expect(api.terminalInput).toHaveBeenCalledTimes(1);
  expect(term.pasted).toEqual(["pasted text"]);
});

it("does not receive input when Cmd+V finds no clipboard text", async () => {
  vi.mocked(api.terminalAttach).mockResolvedValue(snapshot({ agent: "codex" }));
  vi.mocked(api.readClipboardForTerminal).mockResolvedValue(null);

  renderView();
  await waitFor(() => expect(FakeTerminal.last!.keyHandler).not.toBeNull());
  await act(async () => {
    expect(FakeTerminal.last!.keyHandler!({
      type: "keydown", metaKey: true, key: "v", preventDefault: () => {},
    })).toBe(false);
  });
  expect(api.readClipboardForTerminal).toHaveBeenCalledTimes(1);
  expect(api.terminalInput).not.toHaveBeenCalled();
});

it("remounting reuses the live instance instead of rebuilding and replaying", async () => {
  vi.mocked(api.terminalAttach).mockResolvedValue(snapshot({ scrollback: btoa("first") }));

  const view = renderView();
  await waitFor(() => expect(FakeTerminal.last).not.toBeNull());
  const first = FakeTerminal.last!;
  const element = first.element;
  expect(element.isConnected).toBe(true);

  // 切走（unmount）→ 切回（remount）：实例与 DOM 节点存活。
  view.unmount();
  expect(element.isConnected).toBe(false);
  act(() => {
    eventHandlers.get("terminal-output://t-1")!({ payload: { offset: 5, data: btoa("while-away") } });
    eventHandlers.get("terminal-exit://t-1")!({ payload: { exit_code: 0 } });
  });
  expect(new TextDecoder().decode(first.written[first.written.length - 1] as Uint8Array)).toBe("while-away");
  const firstWrites = first.written.length;
  const second = renderView();
  await waitFor(() => expect(element.isConnected).toBe(true));
  // 同一个实例：没有第二个 Terminal 被构造。
  expect(FakeTerminal.last).toBe(first);
  // 不重放 scrollback：回放正是跨尺寸渲染错乱的根源。
  expect(first.written.length).toBe(firstWrites);
  expect(screen.getByText(/AgentTool 已退出/)).toBeTruthy();
  second.unmount();
});

const tick = () => new Promise((r) => setTimeout(r, 5));

it("IME direct-commit punctuation is delivered from the input payload", async () => {
  vi.mocked(api.terminalAttach).mockResolvedValue(snapshot({}));

  renderView();
  await waitFor(() => expect(FakeTerminal.last!.keyHandler).not.toBeNull());
  const term = FakeTerminal.last!;
  // 229 keydown（IME 接管）必须被挡在 xterm 之外（防它的 preventDefault 吞键）。
  expect(term.keyHandler!({ type: "keydown", keyCode: 229, preventDefault: () => {} })).toBe(false);
  // 首键插入——载荷是权威文本；即使 textarea 被清空/不落盘（WebKit 首次
  // 直提交的怪癖，差分永远读空），载荷路径也立即交付。
  term.keyHandler!({ type: "keyup", keyCode: 229 });
  term.captureInputHandler!({ inputType: "insertText", data: "？", stopImmediatePropagation: () => {} });
  expect(api.terminalInput).toHaveBeenCalledWith("t-1", "？", undefined, 0);
});

it("armed input events die at capture so xterm's input path never fires", async () => {
  vi.mocked(api.terminalAttach).mockResolvedValue(snapshot({}));

  renderView();
  await waitFor(() => expect(FakeTerminal.last!.keyHandler).not.toBeNull());
  const term = FakeTerminal.last!;
  // _keyDownSeen 被上一键 keyup 清零后 xterm 的 _inputEvent 会同步交付同一份
  // ev.data——武装窗口内必须在捕获层终结事件，杜绝它的那份。
  const stopped = vi.fn();
  term.keyHandler!({ type: "keydown", keyCode: 229, preventDefault: () => {} });
  term.captureInputHandler!({ inputType: "insertText", data: "？", stopImmediatePropagation: stopped });
  expect(stopped).toHaveBeenCalledTimes(1);
  // 窗口外放行：普通输入不经捕获终结（xterm 原路径负责）。
  const untouched = vi.fn();
  term.keyHandler!({ type: "keydown", key: "a", keyCode: 65, preventDefault: () => {} });
  term.captureInputHandler!({ inputType: "insertText", data: "a", stopImmediatePropagation: untouched });
  expect(untouched).not.toHaveBeenCalled();
});

it("a re-dispatched identical payload for one insertion is delivered once", async () => {
  vi.mocked(api.terminalAttach).mockResolvedValue(snapshot({}));

  renderView();
  await waitFor(() => expect(FakeTerminal.last!.keyHandler).not.toBeNull());
  const term = FakeTerminal.last!;
  term.keyHandler!({ type: "keydown", keyCode: 229, preventDefault: () => {} });
  // 第一次派发：插入落地（textarea 变为 "？"），交付一次。
  term.textarea.value = "？";
  term.captureInputHandler!({ inputType: "insertText", data: "？", stopImmediatePropagation: () => {} });
  expect(api.terminalInput).toHaveBeenCalledWith("t-1", "？", undefined, 0);
  // 按住修饰键连打时 WebKit 会对同一次插入重复派发：载荷相同且 textarea
  // 未再变化 → 不再交付。
  term.captureInputHandler!({ inputType: "insertText", data: "？", stopImmediatePropagation: () => {} });
  // 两份之间隔着 229 keydown 也不放行：值未落新内容，鉴别基线跨窗口保留。
  term.keyHandler!({ type: "keydown", keyCode: 229, preventDefault: () => {} });
  term.captureInputHandler!({ inputType: "insertText", data: "？", stopImmediatePropagation: () => {} });
  await tick();
  await tick();
  expect(
    vi.mocked(api.terminalInput).mock.calls.filter((c) => c[1] === "？"),
  ).toHaveLength(1);
  // 落上新内容后的同载荷是下一次真实按键：正常交付。
  term.textarea.value = "？？";
  term.captureInputHandler!({ inputType: "insertText", data: "？", stopImmediatePropagation: () => {} });
  await tick();
  expect(
    vi.mocked(api.terminalInput).mock.calls.filter((c) => c[1] === "？"),
  ).toHaveLength(2);
});

it("the diff shim ignores non-IME typing and mid-composition states", async () => {
  vi.mocked(api.terminalAttach).mockResolvedValue(snapshot({}));

  renderView();
  await waitFor(() => expect(FakeTerminal.last!.keyHandler).not.toBeNull());
  const term = FakeTerminal.last!;
  // 普通按键（非 229）不武装：输入事件归 xterm 的 keypress 通路。
  term.keyHandler!({ type: "keydown", key: "a", keyCode: 65, preventDefault: () => {} });
  term.textarea.value = "a";
  term.captureInputHandler!({ inputType: "insertText", data: "a", stopImmediatePropagation: () => {} });
  await tick();
  expect(api.terminalInput).not.toHaveBeenCalledWith("t-1", "a", undefined, 0);
  // 候选窗中间态（composition 未结束）不投递。
  term.keyHandler!({ type: "keydown", keyCode: 229, preventDefault: () => {} });
  term.compositionStartHandler!();
  term.textarea.value = "ni";
  term.captureInputHandler!({ inputType: "insertCompositionText", data: "ni", stopImmediatePropagation: () => {} });
  await tick();
  expect(api.terminalInput).not.toHaveBeenCalledWith("t-1", "ni", undefined, 0);
});

it("closes only the selected terminal and switches to another live instance", async () => {
  vi.mocked(api.terminalAttach).mockResolvedValue(snapshot({}));
  vi.mocked(api.terminalClose).mockResolvedValue(snapshot({ session_id: "s1" }));
  vi.mocked(api.terminalList).mockResolvedValue([
    snapshot({ terminal_id: "t-dead", live: false }), snapshot({ terminal_id: "t-live" }),
  ]);
  const navigate = vi.fn();
  renderView(navigate);
  fireEvent.click(await screen.findByRole("button", { name: "更多操作" }));
  const button = await screen.findByRole("menuitem", { name: "关闭终端" });
  await waitFor(() => expect((button as HTMLButtonElement).disabled).toBe(false));
  const current = FakeTerminal.last!;
  fireEvent.click(button);
  await waitFor(() => expect(navigate).toHaveBeenCalledWith(expect.objectContaining({ view: "terminal", terminalId: "t-live" })));
  expect(api.terminalClose).toHaveBeenCalledTimes(1);
  expect(api.terminalClose).toHaveBeenCalledWith("t-1");
  expect(current.disposed).toBe(true);
});

it("uses the close result's verified identity for the final destination", async () => {
  const cases = [
    { sessionId: "new-native-session", expected: { view: "session", sessionId: "new-native-session" } },
    { sessionId: null, expected: { view: "new-session" } },
  ];

  for (const { sessionId, expected } of cases) {
    vi.mocked(api.terminalAttach).mockResolvedValue(snapshot({ live: false }));
    vi.mocked(api.terminalClose).mockResolvedValue(snapshot({ session_id: sessionId }));
    const navigate = vi.fn();
    const view = renderView(navigate);
    fireEvent.click(await screen.findByRole("button", { name: "更多操作" }));
    fireEvent.click(await screen.findByRole("menuitem", { name: "移除终端" }));
    await waitFor(() => expect(navigate).toHaveBeenCalledWith(expected));
    view.unmount();
  }
});

it("does not interrupt the new page when an old terminal close finishes after leaving", async () => {
  const close = deferred<TerminalSnapshot>();
  vi.mocked(api.terminalAttach).mockResolvedValue(snapshot({}));
  vi.mocked(api.terminalClose).mockReturnValue(close.promise);
  const navigate = vi.fn();
  const view = renderView(navigate);
  fireEvent.click(await screen.findByRole("button", { name: "更多操作" }));
  const button = await screen.findByRole("menuitem", { name: "关闭终端" });
  await waitFor(() => expect((button as HTMLButtonElement).disabled).toBe(false));
  fireEvent.click(button);
  view.unmount();
  await act(async () => { close.resolve(snapshot({})); });
  expect(navigate).not.toHaveBeenCalled();
  expect(liveTerminals.has("t-1")).toBe(false);
});

it("keeps a terminal usable when closing fails", async () => {
  vi.mocked(api.terminalAttach).mockResolvedValue(snapshot({}));
  vi.mocked(api.terminalClose).mockRejectedValue(new Error("close failed"));
  const navigate = vi.fn();
  renderView(navigate);
  fireEvent.click(await screen.findByRole("button", { name: "更多操作" }));
  const button = await screen.findByRole("menuitem", { name: "关闭终端" });
  await waitFor(() => expect((button as HTMLButtonElement).disabled).toBe(false));
  const current = FakeTerminal.last!;
  fireEvent.click(button);
  await waitFor(() => expect(toastMock).toHaveBeenCalledWith(expect.stringContaining("close failed")));
  expect(current.disposed).toBe(false);
  expect(navigate).not.toHaveBeenCalled();
});

it("collapses the status sidebar without changing ownership or losing a composer draft", async () => {
  vi.mocked(api.terminalNotifications).mockResolvedValue({ ...await api.terminalNotifications("t-1"), managed: true });
  vi.mocked(api.terminalAttach).mockResolvedValue(snapshot({}));
  const view = renderView();
  const input = await screen.findByRole("textbox", { name: "发送消息" });
  const sidebar = screen.getByRole("complementary", { name: "终端详情栏" });
  expect(within(sidebar).queryByRole("textbox", { name: "发送消息" })).toBeNull();
  expect(within(sidebar).getByRole("button", { name: "写信" })).toBeTruthy();
  fireEvent.change(input, { target: { value: "keep this draft" } });
  fireEvent.click(screen.getByRole("button", { name: "收起详情栏" }));
  expect(screen.queryByRole("complementary", { name: "终端详情栏" })).toBeNull();
  expect(screen.getByRole("textbox", { name: "发送消息" })).toBe(input);
  expect(input).toHaveProperty("value", "keep this draft");
  expect(api.terminalSetManaged).not.toHaveBeenCalled();
  view.unmount();
  renderView();
  await screen.findByRole("button", { name: "展开详情栏" });
  await act(async () => { fireEvent.click(screen.getByRole("button", { name: "展开详情栏" })); });
  expect((screen.getByRole("textbox", { name: "发送消息" }) as HTMLTextAreaElement).value).toBe("keep this draft");
});
it("managed terminals block user input but still answer terminal queries and restore manual input when the user takes control", async () => {
  vi.mocked(api.terminalAttach).mockResolvedValue(snapshot({}));
  renderView();
  await waitFor(() => expect(liveTerminals.get("t-1")?.inputReady).toBe(true));
  const term = FakeTerminal.last!;
  term.focus();
  expect(document.activeElement).toBe(screen.getByRole("textbox", { name: "终端输入" }));
  const base = await api.terminalNotifications("t-1");
  vi.mocked(api.terminalSetManaged).mockResolvedValueOnce({ ...base, revision: 1, input_revision: 1, managed:true });
  const enter = screen.getByRole("button", { name: "开启自动托管" });
  expect(enter.querySelector("svg")?.outerHTML).toBe(renderToStaticMarkup(<Icon name="unlock" />));
  enter.focus();
  fireEvent.click(enter);
  await waitFor(() => expect(api.terminalSetManaged).toHaveBeenCalledWith("t-1", 1, true));
  expect(screen.queryByRole("dialog")).toBeNull();
  await waitFor(() => expect(document.activeElement).toBe(screen.getByRole("textbox", { name: "发送消息" })));
  expect(term.textarea.readOnly).toBe(true);
  term.focus();
  expect(document.activeElement).toBe(screen.getByRole("textbox", { name: "发送消息" }));
  vi.mocked(api.terminalInput).mockClear();
  act(() => { FakeTerminal.last!.dataHandler("user typing"); FakeTerminal.last!.dataHandler("\x1b[1;1R"); });
  expect(api.terminalInput).toHaveBeenCalledWith("t-1", "\x1b[1;1R", undefined, 1);
  expect(api.terminalInput).not.toHaveBeenCalledWith("t-1", "user typing", undefined, 1);
  vi.mocked(api.terminalInput).mockClear();
  act(() => {
    term.dataHandler("\x1b[<64;3;3M"); // no application mouse tracking
    term.modes.mouseTrackingMode = "vt200";
    term.dataHandler("\x1b[<65;3;3M");
    term.dataHandler("\x1b[<0;3;3M");
    term.dataHandler("\x1b[A");
  });
  expect(vi.mocked(api.terminalInput).mock.calls).toEqual([["t-1", "\x1b[<65;3;3M", undefined, 1]]);
  expect(document.activeElement).toBe(screen.getByRole("textbox", { name: "发送消息" }));
  vi.mocked(api.terminalSetManaged).mockResolvedValueOnce({ ...base, revision: 2, input_revision: 2, managed: false });
  const takeControl = screen.getByRole("button", { name: "接管终端" });
  expect(takeControl.querySelector("svg")?.outerHTML).toBe(renderToStaticMarkup(<Icon name="lock" />));
  fireEvent.click(takeControl);
  await waitFor(() => expect(api.terminalSetManaged).toHaveBeenLastCalledWith("t-1", 1, false));
  await waitFor(() => expect(document.activeElement).toBe(screen.getByRole("textbox", { name: "终端输入" })));
  expect(term.textarea.readOnly).toBe(false);
  expect(screen.queryByRole("textbox", { name: "发送消息" })).toBeNull();
  expect(screen.queryByRole("button", { name: "发送" })).toBeNull();
  act(() => FakeTerminal.last!.dataHandler("manual input"));
  expect(api.terminalInput).toHaveBeenCalledWith("t-1", "manual input", undefined, 2);
  vi.mocked(api.terminalNotifications).mockResolvedValue({ ...base, revision: 2, input_revision: 2, draft_revision: 1 });
  fireEvent.click(screen.getByRole("button", { name: "开启自动托管" }));
  const draftDialog = await screen.findByRole("dialog", { name: "开启自动托管" });
  act(() => FakeTerminal.last!.dataHandler("draft"));
  vi.mocked(api.terminalSetManaged).mockRejectedValueOnce("终端输入已变化，请重新开启托管并确认没有草稿。");
  fireEvent.click(within(draftDialog).getByRole("button", { name: "确认无草稿，开启托管" }));
  expect(await within(draftDialog).findByText("终端输入已变化，请重新开启托管并确认没有草稿。")).toBeTruthy();
  expect(term.textarea.readOnly).toBe(false);
  expect(api.terminalInput).toHaveBeenLastCalledWith("t-1", "draft", undefined, 2);
});
it("does not remember the draft prompt choice on cancellation or failed activation", async () => {
  vi.mocked(api.terminalAttach).mockResolvedValue(snapshot({}));
  const base = await api.terminalNotifications("t-1");
  renderView();
  await waitFor(() => expect(liveTerminals.get("t-1")?.inputReady).toBe(true));
  const term = FakeTerminal.last!;
  act(() => { term.dataHandler(" "); term.dataHandler("\x7f"); });
  const enter = screen.getByRole("button", { name: "开启自动托管" });
  const current = { ...base, draft_revision: 2 };
  vi.mocked(api.terminalNotifications).mockResolvedValue(current);
  fireEvent.click(enter);
  const dialog = await screen.findByRole("dialog", { name: "开启自动托管" });
  fireEvent.click(within(dialog).getByRole("checkbox", { name: "不再提示" }));
  fireEvent.click(within(dialog).getByRole("button", { name: "取消" }));
  expect(api.terminalSetManaged).not.toHaveBeenCalled();
  expect(term.textarea.readOnly).toBe(false);

  const waiting = "请先处理运行工具正在等待的确认";
  vi.mocked(api.terminalNotifications).mockResolvedValueOnce({ ...current, waiting: true });
  fireEvent.click(enter);
  await waitFor(() => expect(toastMock).toHaveBeenCalledWith(waiting));
  expect(screen.queryByRole("dialog")).toBeNull();
  expect(api.terminalSetManaged).not.toHaveBeenCalled();

  fireEvent.click(enter);
  const confirm = await screen.findByRole("button", { name: "确认无草稿，开启托管" });
  const skip = screen.getByRole("checkbox", { name: "不再提示" }) as HTMLInputElement;
  expect(skip.checked).toBe(false);
  fireEvent.click(skip);
  vi.mocked(api.terminalSetManaged).mockRejectedValueOnce(waiting);
  fireEvent.click(confirm);
  expect(await screen.findByText(waiting)).toBeTruthy();
  expect(term.textarea.readOnly).toBe(false);
  fireEvent.click(screen.getByRole("button", { name: "取消" }));

  vi.mocked(api.terminalNotifications).mockResolvedValue({ ...current, draft_revision: 3 });
  vi.mocked(api.terminalSetManaged).mockResolvedValueOnce({ ...base, managed: true, revision: 1, input_revision: 1 });
  fireEvent.click(enter);
  const retry = await screen.findByRole("button", { name: "确认无草稿，开启托管" });
  expect(screen.getByRole("checkbox", { name: "不再提示" })).toHaveProperty("checked", false);
  fireEvent.click(retry);
  await screen.findByRole("button", { name: "接管终端" });
  expect(api.terminalSetManaged).toHaveBeenLastCalledWith("t-1", 1, true, 3);
  expect(term.textarea.readOnly).toBe(true);
});
it("remembers a successful draft opt-out across remounts but still blocks authorization and checks the latest input", async () => {
  vi.mocked(api.terminalAttach).mockResolvedValue(snapshot({}));
  const base = await api.terminalNotifications("t-1");
  vi.mocked(api.terminalNotifications).mockResolvedValue({ ...base, draft_revision: 2 });
  const first = renderView();
  fireEvent.click(await screen.findByRole("button", { name: "开启自动托管" }));
  const dialog = await screen.findByRole("dialog", { name: "开启自动托管" });
  fireEvent.click(within(dialog).getByRole("checkbox", { name: "不再提示" }));
  vi.mocked(api.terminalSetManaged).mockResolvedValueOnce({ ...base, managed: true, revision: 1, input_revision: 1 });
  fireEvent.click(within(dialog).getByRole("button", { name: "确认无草稿，开启托管" }));
  await screen.findByRole("button", { name: "接管终端" });
  expect(api.terminalSetManaged).toHaveBeenCalledWith("t-1", 1, true, 2);
  first.unmount();
  viewState.clear();
  vi.mocked(api.terminalSetManaged).mockClear();
  const manual = { ...base, revision: 2, input_revision: 2, draft_revision: 5 };
  vi.mocked(api.terminalNotifications).mockResolvedValue({ ...manual, waiting: true });
  renderView();
  const enter = await screen.findByRole("button", { name: "开启自动托管" });
  fireEvent.click(enter);
  await waitFor(() => expect(toastMock).toHaveBeenCalledWith("请先处理运行工具正在等待的确认"));
  expect(api.terminalSetManaged).not.toHaveBeenCalled();
  expect(screen.queryByRole("dialog")).toBeNull();

  vi.mocked(api.terminalNotifications).mockResolvedValue({ ...manual, draft_revision: 6 });
  vi.mocked(api.terminalSetManaged).mockResolvedValueOnce({ ...base, managed: true, revision: 3, input_revision: 3 });
  fireEvent.click(enter);
  await screen.findByRole("button", { name: "接管终端" });
  expect(api.terminalSetManaged).toHaveBeenCalledWith("t-1", 1, true, 6);
  expect(screen.queryByRole("dialog")).toBeNull();
});
it("keeps the managed composer focused and usable with the sidebar closed after remount", async () => {
  vi.mocked(api.terminalAttach).mockResolvedValue(snapshot({}));
  const base = { ...await api.terminalNotifications("t-1"), managed:true, active_terminal_id: "t-1" };
  vi.mocked(api.terminalNotifications).mockResolvedValue(base);
  const first = renderView();
  await waitFor(() => expect(document.activeElement).toBe(screen.getByRole("textbox", { name: "发送消息" })));
  first.unmount();
  renderView();
  await waitFor(() => expect(liveTerminals.get("t-1")?.onManagedFocus).toBeTypeOf("function"));
  const input = screen.getByRole("textbox", { name: "发送消息" });
  FakeTerminal.last!.focus();
  expect(document.activeElement).toBe(input);
  fireEvent.click(screen.getByRole("button", { name: "收起详情栏" }));
  FakeTerminal.last!.focus();
  expect(document.activeElement).toBe(input);
  fireEvent.change(input, { target: { value: "继续验证" } });
  fireEvent.click(screen.getByRole("button", { name: "发送" }));
  await waitFor(() => expect(input).toHaveProperty("value", ""));
  expect(api.terminalSendMessage).toHaveBeenCalledWith("t-1", base.identity_revision, "继续验证", "queue");
  await waitFor(() => expect(input).toHaveProperty("disabled", false));
  fireEvent.change(input, { target: { value: "待发草稿" } });
  fireEvent.click(screen.getByRole("button", { name: "发送模式：排队发送" }));
  const switchMode = async (managed: boolean, revision: number) => {
    vi.mocked(api.terminalNotifications).mockResolvedValue({ ...base, revision, input_revision: revision, managed });
    await act(async () => { eventHandlers.get("terminal-notifications-changed")?.({ payload: null }); });
  };
  await switchMode(false, 2);
  await waitFor(() => expect(document.activeElement).toBe(screen.getByRole("textbox", { name: "终端输入" })));
  expect(screen.queryByRole("textbox", { name: "发送消息" })).toBeNull();
  expect(screen.queryByRole("button", { name: "发送模式：立即插队" })).toBeNull();
  await switchMode(true, 3);
  const restored = await screen.findByRole("textbox", { name: "发送消息" });
  expect(restored).toHaveProperty("value", "待发草稿");
  expect(screen.getByRole("button", { name: "发送模式：立即插队" })).toBeTruthy();
  await waitFor(() => expect(document.activeElement).toBe(restored));
  expect(api.terminalSendMessage).toHaveBeenCalledTimes(1);
});
it("preserves an unsent terminal draft when its Session gets a replacement terminal", async () => {
  const base = await api.terminalNotifications("t-1");
  vi.mocked(api.terminalNotifications).mockImplementation(async terminalId => ({ ...base, terminal_id: terminalId, managed: true }));
  vi.mocked(api.terminalAttach).mockImplementation(async id => snapshot({terminal_id:id}));
  const first=render(<SessionTerminalView terminalId="t-1" navigate={vi.fn()} />);
  const input=await screen.findByRole("textbox",{name:"发送消息"});
  await waitFor(()=>expect(input).toHaveProperty("disabled",false));
  fireEvent.change(input,{target:{value:"keep my unsent draft"}});
  first.unmount();
  render(<SessionTerminalView terminalId="t-new" navigate={vi.fn()} />);
  await waitFor(()=>expect(screen.getByRole("textbox",{name:"发送消息"})).toHaveProperty("value","keep my unsent draft"));
});

it("keeps the unread mailbox and its focus when returning before notification state arrives", async () => {
  vi.mocked(api.terminalAttach).mockResolvedValue(snapshot({}));
  vi.mocked(api.mailboxList).mockResolvedValue({
    items: [{ id: "mail-1", reply_required:false, replied:false, recipient_session_id: "s1", sender_session_id: "system", body: "待处理消息", created_at: "2026-11-11T00:00:00Z", read_at: null, revision: 1 }],
    total: 1, unread: 1, next_cursor: null,
  });
  const first = renderView();
  await screen.findByRole("button", { name: "查看来信：待处理消息" });
  first.unmount();

  const confirmed = await api.terminalNotifications("t-1");
  const pending = deferred<TerminalNotifications>();
  vi.mocked(api.terminalNotifications).mockReturnValue(pending.promise);
  vi.mocked(api.mailboxList).mockImplementation(() => new Promise(() => {}));
  renderView();

  expect(screen.getByRole("button", { name: "查看来信：待处理消息" })).toBeTruthy();
  expect(screen.queryByText("对话就绪后可以使用信箱。")).toBeNull();
  expect(screen.queryByRole("textbox", { name: "发送消息" })).toBeNull();
  expect(screen.queryByRole("button", { name: "写信" })).toBeNull();
  const title = screen.getByRole("button", { name: "信箱（1）" });
  title.focus();

  await act(async () => { pending.resolve(confirmed); });
  expect(document.activeElement).toBe(title);
  expect(screen.queryByRole("textbox", { name: "发送消息" })).toBeNull();
  expect(screen.getByRole("button", { name: "写信" })).toBeTruthy();

  // A real unbind clears the old mailbox immediately and waits for confirmation.
  pushIdentity(null, 2);
  expect(screen.queryByRole("button", { name: "查看来信：待处理消息" })).toBeNull();
  expect(screen.queryByRole("textbox", { name: "发送消息" })).toBeNull();
  const unbound = deferred<TerminalNotifications>();
  vi.mocked(api.terminalNotifications).mockReturnValue(unbound.promise);
  act(() => eventHandlers.get("terminal-notifications-changed")?.({ payload: null }));
  await act(async () => { unbound.resolve({ ...confirmed, session_id: null, identity_revision: 2, revision: 1 }); });
  expect(screen.getByText("对话就绪后可以使用信箱。")).toBeTruthy();
});
