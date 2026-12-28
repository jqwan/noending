import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { useContext, useState } from "react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import SidebarSessionRow from "../layout/SidebarSessionRow";
import { ConversationDesk, ConversationPages } from "./ConversationDesk";
import { ConversationPair, conversationId, SplitButton, useConversationPane, type ChatRoute } from "./conversationPanes";
import type { Route } from "./routes";
import type { LinkedSource } from "../features/workspaces/linked";
import { EVT_REMOVED, removedTargets } from "./removedTargets";

const state = vi.hoisted(() => ({ peers: [] as LinkedSource[], terminals: [] as { terminal_id: string; session_id: string; live: boolean }[], prepare: vi.fn() }));
vi.mock("../features/sessions/useSessionTerminals", () => ({ useSessionTerminals: () => ({ terminals: state.terminals }) }));
vi.mock("./navigation", () => ({ prepareNavigation: state.prepare }));
vi.mock("../features/workspaces/linked", () => ({ useLinked: () => state.peers, DeviceMark: () => <span>设备</span> }));
vi.mock("../layout/useSidebarData", () => ({
  sidebarSessions: { useValue: () => ({ value: ["A", "B", "C"].map(id => ({ id, title: "会话" + id, agent: "codex" })) }) },
}));

const alpha = "https://a.example";
function route(id: string): ChatRoute { return { view: "session", sessionId: id, entry: "conversation", initialTitle: "会话" + id }; }
const peer: ChatRoute = { view: "linked", origin: alpha, target: { kind: "session", id: "A", title: "另一台电脑", entry: "conversation" } };
function Pane({ current, open }: { current: Route; open: (route: Route) => void }) {
  const pane = useConversationPane();
  return <div data-testid={pane.main ? "left" : "right"}>
    <h1 className="page-title">{current.view === "session" && current.sessionId}</h1><SplitButton />
    <p>{conversationId(current)}</p>
    <span>{current.view === "session" ? current.entry ?? "detail" : current.view}</span>
    {["A", "C"].map(sessionId => <div key={sessionId}>
      <button onClick={() => open({ view: "terminal", initialSessionId: sessionId, terminalId: "tty-" + sessionId })}>终端{sessionId}</button>
      <button onClick={() => open({ view: "session", sessionId })}>详情{sessionId}</button>
      <button onClick={() => open(route(sessionId))}>聊天{sessionId}</button>
    </div>)}
    <span>{pane.active ? "获得焦点" : "保持打开"}</span>
    <div className="terminal-message-composer"><textarea aria-label="草稿" /></div>
  </div>;
}
function Entry({ open }: { open: (r: Route) => void }) {
  const pair = useContext(ConversationPair);
  return <>
    <button onClick={() => open(route("B"))}>主栏B</button>
    <button onClick={() => pair?.beside(route("C"))}>右栏C</button>
    <button onClick={() => pair?.beside(peer)}>另一台</button>
  </>;
}
function Example({ sidebar = false }: { sidebar?: boolean } = {}) {
  const [current, set] = useState<Route>(route("A"));
  return <ConversationDesk route={current} navigate={set}>
    <Entry open={set} />
    {sidebar && ["A", "B", "C", "D", "E"].map(id => <SidebarSessionRow key={id}
      route={current} navigate={set} toolStatus={null} loading={false}
      resumeState={{ available: true, reason: null }}
      session={{ id, sessionId: id, title: "列表" + id, cwd: null, project_id: null, agent: "codex",
        terminals: [], last_conversation_at: null, archived_at: null, activityAt: 0 }} />)}
    <ConversationPages hidden={false} render={(secondary, open) => <Pane current={secondary} open={open} />}>
      <Pane current={current} open={set} />
    </ConversationPages>
  </ConversationDesk>;
}
const click = (name: string) => fireEvent.click(screen.getByRole("button", { name }));
const other = () => screen.queryByTestId("right");
beforeEach(() => {
  state.peers = [];
  state.terminals = [];
  state.prepare.mockReset().mockImplementation(r => r);
  removedTargets.sessions.clear();
});
afterEach(() => { cleanup(); removedTargets.sessions.clear(); vi.restoreAllMocks(); });

it("opens a second session without replacing the first, scopes keyboard focus and collapses a duplicate route", async () => {
  render(<Example />);
  const editor = screen.getByLabelText("草稿");
  fireEvent.change(editor, { target: { value: "还没写完" } });
  click("添加分屏");
  expect(screen.queryByRole("option", { name: "会话A" })).toBeNull();
  const filter = screen.getByRole("combobox");
  fireEvent.change(filter, { target: { value: "会话B" } });
  fireEvent.keyDown(filter, { key: "Enter", isComposing: true });
  expect(other()).toBeNull();
  fireEvent.keyDown(filter, { key: "Enter" });
  expect(within(other()!).getByText(conversationId(route("B"))!)).toBeTruthy();
  expect(within(other()!).getByText("获得焦点")).toBeTruthy();
  expect(editor).toHaveProperty("value", "还没写完");
  fireEvent.keyDown(window, { key: "Tab", ctrlKey: true });
  expect(within(screen.getByTestId("left")).getByText("获得焦点")).toBeTruthy();
  click("主栏B");
  expect(other()).toBeNull();
  fireEvent.keyDown(window, { key: "Tab", ctrlKey: true });
  expect(within(screen.getByTestId("left")).getByText(conversationId(route("A"))!)).toBeTruthy();
});

it("uses two retained tabs at small widths, and never reopens a closed chat from a delayed preparation", async () => {
  vi.spyOn(HTMLElement.prototype, "clientWidth", "get").mockReturnValue(480);
  render(<Example />);
  click("右栏C");
  expect(screen.getByRole("group", { name: "分屏会话" })).toBeTruthy();
  expect(screen.getByTestId("left").closest("[hidden]")).not.toBeNull();
  click("会话A");
  expect(other()?.closest("[hidden]")).not.toBeNull();
  let finish!: (route: Route) => void;
  state.prepare.mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }));
  click("添加分屏");
  fireEvent.click(screen.getByRole("option", { name: /会话B/ }));
  click("会话C");
  click("关闭分屏");
  await act(async () => finish(route("B")));
  expect(other()).toBeNull();
  click("右栏C");
  removedTargets.sessions.add("C");
  act(() => window.dispatchEvent(new CustomEvent(EVT_REMOVED)));
  await waitFor(() => expect(other()).toBeNull());
});

it("finds a linked conversation by ID among duplicate titles", () => {
  const target = { id: "ab123456-0000-4000-8000-000000000001", title: "接续", agent: "codex" };
  state.peers = [{ origin: alpha, state: "online", name: "Windows", grant: "same", memory: { grant: "same" },
    sessions: [target, { ...target, id: "different" }] } as unknown as LinkedSource];
  render(<Example />);
  click("添加分屏");
  const input = screen.getByRole("combobox");
  fireEvent.change(input, { target: { value: "AB123456" } });
  expect(screen.getAllByRole("option")).toHaveLength(1);
  fireEvent.keyDown(input, { key: "Enter" });
  expect(other()?.textContent).toContain(target.id);
});

it("separates a same-ID peer, and closes its pane instead of carrying it into a new grant", () => {
  const source = (grant: string) => ({ origin: alpha, state: "online", grant, memory: { grant }, sessions: [] } as unknown as LinkedSource);
  state.peers = [source("old")];
  const ui = render(<Example />);
  click("另一台");
  expect(within(other()!).getByText(conversationId(peer)!)).toBeTruthy();
  state.peers = [source("new")];
  ui.rerender(<Example />);
  expect(other()).toBeNull();
});

it("starts beside a terminal and changes either pane's subpage without replacing the other", () => {
  render(<Example />);
  const left = within(screen.getByTestId("left"));
  fireEvent.click(left.getByText("终端A"));
  click("右栏C");
  const right = within(other()!);
  const editor = left.getByLabelText("草稿");
  fireEvent.change(editor, { target: { value: "留在左侧" } });
  for (const [action, view] of [["详情C", "detail"], ["终端C", "terminal"], ["聊天C", "conversation"]]) {
    fireEvent.click(right.getByText(action));
    expect(right.getByText(view)).toBeTruthy();
    expect(left.getByText("terminal")).toBeTruthy();
    expect(editor).toHaveProperty("value", "留在左侧");
  }
  fireEvent.click(right.getByText("终端C"));
  fireEvent.click(left.getByText("详情A"));
  expect(right.getByText("terminal")).toBeTruthy();
  click("右栏C");
  expect(right.getByText("terminal")).toBeTruthy();
  expect(left.getByText("detail")).toBeTruthy();
  expect(right.getByText("获得焦点")).toBeTruthy();
  fireEvent.click(right.getByRole("button", { name: "关闭分屏" }));
  expect(other()).toBeNull();
  expect(left.getByText("detail")).toBeTruthy();
  click("添加分屏");
  expect(screen.queryByRole("option", { name: "会话A" })).toBeNull();
  fireEvent.click(screen.getByRole("option", { name: "会话C" }));
  expect(within(other()!).getByText("detail")).toBeTruthy();
});

it("does not collapse split view when navigating from a companion back to the main session", () => {
  render(<Example />);
  click("右栏C");
  const right = within(other()!);
  fireEvent.click(right.getByText("终端C"));
  fireEvent.click(right.getByText("详情A"));
  const left = within(screen.getByTestId("left"));
  expect(left.getByText("detail")).toBeTruthy();
  expect(left.getByText("获得焦点")).toBeTruthy();
  expect(right.getByText("terminal")).toBeTruthy();
  expect(conversationId({view:"terminal", terminalId:"t", initialSessionId:"A"})).toBe(conversationId(route("A")));
  expect(conversationId({view:"terminal", terminalId:"A"})).not.toBe(conversationId(route("A")));
});

it("pairs a running terminal with an existing instance, falling back to chat without launching a stopped instance", () => {
  state.terminals = [
    { terminal_id: "tty-A", session_id: "A", live: true },
    { terminal_id: "tty-C", session_id: "C", live: true },
  ];
  const page = render(<Example />);
  fireEvent.click(within(screen.getByTestId("left")).getByText("终端A"));
  click("右栏C");
  expect(within(other()!).getByText("terminal")).toBeTruthy();
  // Rebinding a live terminal onto the other pane's session must not attach twice.
  state.terminals[1].session_id = "A";
  page.rerender(<Example />);
  expect(other()).toBeNull();
  state.terminals[1] = { terminal_id: "tty-C", session_id: "C", live: false };
  page.rerender(<Example />);
  click("右栏C");
  expect(within(other()!).getByText("conversation")).toBeTruthy();
});

it("routes sidebar picks to the active pane and focuses sessions already on screen", () => {
  render(<Example sidebar />);
  click("右栏C");
  const left = within(screen.getByTestId("left"));
  const right = within(other()!);
  fireEvent.pointerDown(right.getByLabelText("草稿"));
  click("列表B");
  expect(left.getByText(conversationId(route("A"))!)).toBeTruthy();
  expect(right.getByText(conversationId(route("B"))!)).toBeTruthy();
  expect(screen.getByRole("button", { name: "列表B" }).getAttribute("aria-current")).toBe("page");
  click("列表A");
  expect(left.getByText("获得焦点")).toBeTruthy();
  click("列表C");
  expect(left.getByText(conversationId(route("C"))!)).toBeTruthy();
  expect(right.getByText(conversationId(route("B"))!)).toBeTruthy();
  click("列表B");
  expect(right.getByText("获得焦点")).toBeTruthy();
});

const openSplit = (id: string) => fireEvent.click(screen.getByText("列表" + id, { selector: ".sidebar-session-title-text" }), { altKey: true });
const area = (id: string) => screen.getByRole("heading", { name: id }).closest<HTMLElement>(".session-content")!;
const closeSplit = (id: string) => fireEvent.click(within(area(id)).getByLabelText("关闭分屏"));
function measure(width: number, height: number) {
  vi.spyOn(HTMLElement.prototype, "clientWidth", "get").mockReturnValue(width);
  vi.spyOn(HTMLElement.prototype, "clientHeight", "get").mockReturnValue(height);
}
it("keeps independent editors through zoom, grid expansion and promotion of a new main pane", () => {
  measure(1040, 790);
  render(<Example sidebar />);
  openSplit("B");
  const editor = within(area("B")).getByLabelText("草稿");
  fireEvent.change(editor, { target: { value: "未发送" } });
  openSplit("C");
  expect(area("A").style.gridRow).toBe("1 / -1");
  expect(area("C").style.gridRow).toBe("3");
  expect(screen.getByLabelText("分屏高度").getAttribute("aria-orientation")).toBe("horizontal");
  fireEvent.keyDown(screen.getByLabelText("分屏高度"), { key: "ArrowDown" });
  expect(screen.getByLabelText("分屏高度").getAttribute("aria-valuenow")).toBe("399");
  fireEvent.doubleClick(screen.getByRole("heading", { name: "C" }));
  expect(screen.getAllByRole("heading")).toHaveLength(1);
  click("恢复分屏");
  openSplit("D");
  expect(area("D").style.gridColumn).toBe("3");
  expect(area("C").style.gridColumn).toBe("1");
  expect(screen.getAllByRole("heading")).toHaveLength(4);
  closeSplit("A");
  expect(within(area("B")).getByLabelText("草稿")).toBe(editor);
  expect(editor).toHaveProperty("value", "未发送");
  closeSplit("D");
  closeSplit("C");
  expect(screen.getByLabelText("草稿")).toBe(editor);
  expect(screen.queryByLabelText("关闭分屏")).toBeNull();
});
it("switches overflow tabs without reshuffling other panes and cycles backwards", () => {
  measure(1050, 705);
  render(<Example sidebar />);
  for (const id of ["B", "C", "D", "E"]) openSplit(id);
  expect(screen.getAllByRole("heading").map(h => h.textContent)).toEqual(["A","B","C","E"]);
  expect(screen.getAllByLabelText("草稿")).toHaveLength(5);
  fireEvent.click(screen.getByText("列表A", { selector: ".sidebar-session-title-text" }));
  expect(area("E")).toBeTruthy();
  fireEvent.click(within(screen.getByRole("group", { name: "分屏会话" })).getByText("列表D"));
  expect(screen.queryByRole("heading", { name: "E" })).toBeNull();
  fireEvent.keyDown(window, { key: "Tab", ctrlKey: true, shiftKey: true });
  expect(area("C").dataset.current).toBe("true");
  fireEvent.click(within(area("C")).getByText("终端C"));
  expect(screen.getByText("terminal")).toBeTruthy();
  fireEvent.click(screen.getByText("列表E", { selector: ".sidebar-session-title-text" }));
  expect(screen.getByText("terminal")).toBeTruthy();
  openSplit("B");
  expect(screen.getAllByLabelText("草稿")).toHaveLength(5);
});

it("keeps rapid additions in order when their preparations resolve in reverse", async () => {
  measure(1400, 800);
  render(<Example sidebar />);
  let finish!: (route: Route) => void;
  state.prepare.mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }));
  openSplit("B");
  openSplit("C");
  await act(async () => finish(route("B")));
  expect(screen.getAllByRole("heading").map(h => h.textContent)).toEqual(["A", "B", "C"]);
  expect(area("C").dataset.current).toBe("true");
});

it("does not cancel the first title drag when the previous composer blurs", () => {
  measure(1200, 730);
  render(<Example sidebar />);
  openSplit("B");
  const first = area("A"), second = area("B");
  const old = Object.getOwnPropertyDescriptor(document, "elementFromPoint");
  Object.defineProperty(document, "elementFromPoint", { configurable: true, value: () => first });
  vi.stubGlobal("PointerEvent", MouseEvent);
  try {
    const input = within(first).getByLabelText("草稿");
    act(() => input.focus());
    fireEvent.pointerDown(within(second).getByRole("heading"), { clientX: 810 });
    act(() => input.blur());
    fireEvent.pointerMove(first, { clientX: 100 });
    expect(first.dataset.drop).toBe("swap");
    fireEvent.pointerUp(first, { clientX: 100 });
    expect(first.dataset.drop).toBeUndefined();
    expect(screen.getAllByRole("heading").map(h => h.textContent)).toEqual(["B", "A"]);
    expect(area("B")).toBe(second);
    expect(area("A")).toBe(first);
  } finally {
    vi.unstubAllGlobals();
    if (old) Object.defineProperty(document, "elementFromPoint", old);
    else Reflect.deleteProperty(document, "elementFromPoint");
  }
});
