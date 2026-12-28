import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { useContext, useState } from "react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { ConversationDesk, ConversationPages } from "./ConversationDesk";
import { ConversationPair, conversationId, SplitButton, useConversationPane, type ChatRoute } from "./conversationPanes";
import type { Route } from "./routes";
import type { LinkedSource } from "../features/workspaces/linked";
import { EVT_REMOVED, removedTargets } from "./removedTargets";

const state = vi.hoisted(() => ({ peers: [] as LinkedSource[], prepare: vi.fn() }));
vi.mock("./navigation", () => ({ prepareNavigation: state.prepare }));
vi.mock("../features/workspaces/linked", () => ({ useLinked: () => state.peers, DeviceMark: () => <span>设备</span> }));
vi.mock("../layout/useSidebarData", () => ({
  sidebarSessions: { useValue: () => ({ value: ["A", "B", "C"].map(id => ({ id, title: "会话" + id, agent: "codex" })) }) },
}));

const alpha = "https://a.example";
function route(id: string): ChatRoute { return { view: "session", sessionId: id, entry: "conversation", initialTitle: "会话" + id }; }
const peer: ChatRoute = { view: "linked", origin: alpha, target: { kind: "session", id: "A", title: "另一台电脑", entry: "conversation" } };
function Pane({ current }: { current: Route }) {
  const pane = useConversationPane();
  return <div data-testid={pane.right ? "right" : "left"}>
    <SplitButton />
    <p>{conversationId(current)}</p>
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
function Example() {
  const [current, set] = useState<Route>(route("A"));
  return <ConversationDesk route={current} navigate={set}>
    <Entry open={set} />
    <ConversationPages hidden={false} render={secondary => <Pane current={secondary} />}>
      <Pane current={current} />
    </ConversationPages>
  </ConversationDesk>;
}
const click = (name: string) => fireEvent.click(screen.getByRole("button", { name }));
const other = () => screen.queryByTestId("right");
beforeEach(() => {
  state.peers = [];
  state.prepare.mockReset().mockImplementation(r => r);
  removedTargets.sessions.clear();
});
afterEach(() => { cleanup(); removedTargets.sessions.clear(); vi.restoreAllMocks(); });

it("opens a second session without replacing the first, scopes keyboard focus and collapses a duplicate route", async () => {
  render(<Example />);
  const editor = screen.getByLabelText("草稿");
  fireEvent.change(editor, { target: { value: "还没写完" } });
  click("并排查看会话");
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
  expect(screen.getByRole("group", { name: "并排会话" })).toBeTruthy();
  expect(screen.getByTestId("left").closest("[hidden]")).not.toBeNull();
  click("会话A");
  expect(other()?.closest("[hidden]")).not.toBeNull();
  let finish!: (route: Route) => void;
  state.prepare.mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }));
  click("更换并排会话");
  fireEvent.click(screen.getByRole("option", { name: /会话B/ }));
  click("退出并排查看");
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
  click("并排查看会话");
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
