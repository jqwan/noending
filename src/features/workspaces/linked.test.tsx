import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { viewState } from "../../hooks/useViewState";
import { api } from "../../api";
import CommandPalette from "../../components/CommandPalette";
import { createMobileApi } from "../../mobile/api";
import { createMemory } from "../../mobile/MobileApp";
import { DeviceMark, LinkedProvider, useLinked } from "./linked";
import { messageLink } from "../sessions/messageNavigation";

vi.mock("../../api", () => ({ api: { lookupNavigation: vi.fn(async () => ({ items: [], has_more: false })),
  searchHistoryMessages: vi.fn(async () => ({ items: [{ session_id: "same", id: "m", title: "本机结果", snippet: "关键词" }], has_more: false })) } }));
afterEach(() => { cleanup(); viewState.clear(); localStorage.clear(); vi.clearAllMocks(); vi.useRealTimers(); });

function fixture(name = "office") {
  const origin = "https://" + name + ".test.ts.net";
  const status = { authorized: true, device_id: "g1", history_search: true };
  const response = { items: [{ id: "m", title: name + "的会话", session_id: "same", snippet: "关键词", ordinal: 34 }], has_more: false };
  const read = vi.fn(async (path: string, _body?: unknown, grant?: string): Promise<unknown> => {
    if (path === "/status") return status;
    if (grant !== status.device_id) throw Error("unbound");
    if (path === "/directory-version") return "stable";
    if (path.startsWith("/history-search?")) return response;
    if (path.startsWith("/sessions?")) return [{ id: "same", title: "已读取" }];
    return [];
  });
  return { source: { name, origin, memory: createMemory(), api: createMobileApi(<T,>(p: string, b?: unknown, g?: string) => read(p, b, g) as Promise<T>, origin) },
    status, read };
}

function Directory() {
  return <>{useLinked().map(s => <div key={s.origin}>
    <DeviceMark {...s} /><span>{s.state}</span><span>{s.sessions[0]?.title}</span>
  </div>)}</>;
}

it("keeps device names out of rows and separates equal message IDs across devices, then drops revoked results", async () => {
  const a = fixture(), b = fixture("dev");
  const navigate = vi.fn();
  render(<LinkedProvider sources={[a.source, b.source]}><CommandPalette onClose={vi.fn()} navigate={navigate} /></LinkedProvider>);
  fireEvent.click(screen.getByRole("button", { name: "历史消息" }));
  fireEvent.change(screen.getByRole("combobox"), { target: { value: "关键词" } });
  await screen.findByText("本机结果");
  await screen.findByText("office的会话");
  await screen.findByText("dev的会话");
  expect(screen.getByLabelText("来自 office").textContent).toBe("");
  expect(screen.getByLabelText("来自 dev").getAttribute("data-tone")).not.toEqual(screen.getByLabelText("来自 office").getAttribute("data-tone"));
  a.status.authorized = false;
  act(() => window.dispatchEvent(new Event("online")));
  await waitFor(() => expect(screen.queryByText("office的会话")).toBeNull());
  fireEvent.click(await screen.findByText("dev的会话"));
  expect(navigate).toHaveBeenCalledWith({ view: "linked", origin: b.source.origin,
    target: { kind: "session", id: "same", title: "dev的会话", entry: "conversation",
      messageAnchor: { id: "m", ordinal: 34, requestId: expect.any(Number), grant: "g1",
        search: { query: "关键词", hits: [{ id: "m", ordinal: 34 }], more: false } } } });
});

it("binds a session search to exactly one peer without calling the local message search", async () => {
  const a = fixture(), b = fixture("other");
  render(<LinkedProvider sources={[a.source, b.source]}><CommandPalette onClose={vi.fn()} navigate={vi.fn()}
    linkedSession={{ origin: a.source.origin, id: "same" }} /></LinkedProvider>);
  fireEvent.change(screen.getByRole("combobox"), { target: { value: "two words" } });
  await screen.findByText("office的会话");
  expect(api.searchHistoryMessages).not.toHaveBeenCalled();
  expect(a.read).toHaveBeenCalledWith("/history-search?q=two+words&session_id=same", undefined, "g1");
  expect(b.read.mock.calls.some(([path]) => path.startsWith("/history-search"))).toBe(false);
});

it("只在原工作区和授权下解析消息链接，粘贴时不向任何设备转发链接", async () => {
  const a = fixture(), b = fixture("other");
  const navigate = vi.fn();
  const value = messageLink({ sessionId: "same", remote: { origin: a.source.origin, grant: "g1" } }, { id: "m", ordinal: 34 });
  render(<LinkedProvider sources={[a.source, b.source]}><Directory />
    <CommandPalette onClose={vi.fn()} navigate={navigate} /></LinkedProvider>);
  await screen.findAllByText("online");
  fireEvent.click(screen.getByRole("button", { name: "历史消息" }));
  const input = screen.getByRole("combobox");
  fireEvent.change(input, { target: { value } });
  fireEvent.click(await screen.findByRole("option", { name: /打开第 34 条消息/ }));
  expect(navigate).toHaveBeenCalledWith({ view: "linked", origin: a.source.origin,
    target: { kind: "session", id: "same", title: "已读取", entry: "conversation",
      messageAnchor: { id: "m", ordinal: 34, requestId: expect.any(Number), grant: "g1" } } });
  a.status.device_id = "new-grant";
  act(() => window.dispatchEvent(new Event("online")));
  await screen.findByText("无法打开这条消息链接");
  fireEvent.keyDown(input, { key: "Enter" });
  expect(navigate).toHaveBeenCalledTimes(1);
  expect(api.searchHistoryMessages).not.toHaveBeenCalled();
  expect([...a.read.mock.calls, ...b.read.mock.calls].some(([path]) => path.startsWith("/history-search"))).toBe(false);
});

it("skips unchanged pages, retains the directory on transient disconnect and clears it on revocation", async () => {
  vi.useFakeTimers();
  const peer = fixture();
  await act(async () => { render(<LinkedProvider sources={[peer.source]}><Directory /></LinkedProvider>); });
  expect(screen.getByText("已读取")).toBeTruthy();
  await act(() => vi.advanceTimersByTimeAsync(6900));
  const count = (path: string) => peer.read.mock.calls.filter(([p]) => p === path).length;
  expect(count("/directory-version")).toBe(2);
  expect(count("/projects")).toBe(1);
  act(() => window.dispatchEvent(new Event("offline")));
  expect(screen.getByText("offline")).toBeTruthy();
  expect(screen.getByText("已读取")).toBeTruthy();
  peer.status.authorized = false;
  await act(async () => { window.dispatchEvent(new Event("online")); });
  expect(screen.getByText("unauthorized")).toBeTruthy();
  expect(screen.queryByText("已读取")).toBeNull();
});

it("retains first-assigned device tones on removal, insertion, reorder and a cold reload", async () => {
  const a = fixture().source, b = fixture("dev").source, c = fixture("lab").source;
  const list = (sources: typeof a[]) => <LinkedProvider sources={sources}><Directory /></LinkedProvider>;
  const page = render(list([a, b]));
  const tone = (name: string) => screen.getByLabelText("来自 " + name).dataset.tone;
  await screen.findAllByText("online");
  const first = tone("dev");
  expect(first).toBe("1");
  page.rerender(list([b]));
  expect(tone("dev")).toBe(first);
  page.rerender(list([b, c]));
  expect(tone("dev")).toBe(first);
  const next = tone("lab");
  expect(next).not.toBe(first);
  page.rerender(list([c, b]));
  expect(tone("lab")).toBe(next);
  page.unmount();
  viewState.clear();
  render(list([b, c]));
  await screen.findAllByText("online");
  expect(tone("dev")).toBe(first);
  expect(tone("lab")).toBe(next);
});

it("uses the same 13px mark in personal mail and rows, greys offline and never guesses ambiguous names", async () => {
  const a = fixture().source, b = fixture("dev").source;
  const mail = (sources: typeof a[]) => <LinkedProvider sources={sources}>
    <Directory /><div className="mailbox-message-item"><DeviceMark name="dev" /><button>查看来信</button></div>
    <DeviceMark name="未知设备" />
  </LinkedProvider>;
  const page = render(mail([a, b]));
  await screen.findAllByText("online");
  const [row, sender] = screen.getAllByLabelText("来自 dev");
  expect(sender.dataset.tone).toBe(row.dataset.tone);
  expect(sender.querySelector("svg")?.getAttribute("width")).toBe("13");
  expect(row.querySelector("svg")?.getAttribute("height")).toBe("13");
  expect(screen.getByLabelText("来自 未知设备").dataset.tone).toBeUndefined();
  act(() => window.dispatchEvent(new Event("offline")));
  expect(sender.dataset.offline).toBe("true");
  expect(sender.title).toContain("暂时离线");
  act(() => screen.getByRole("button", { name: "查看来信" }).focus());
  expect(screen.getByText(sender.title)).toBeTruthy();
  await act(async () => { window.dispatchEvent(new Event("online")); });
  expect(sender.dataset.offline).toBeUndefined();
  expect(sender.dataset.tone).toBe("1");
  page.rerender(mail([b, { ...a, origin: "https://dev.other.ts.net", name: "dev.other.ts.net" }]));
  expect(sender.dataset.tone).toBeUndefined();
  expect(sender.title).toBe("来自 dev");
  expect(row.dataset.tone).toBe("1");
  await screen.findAllByText("online");
});
