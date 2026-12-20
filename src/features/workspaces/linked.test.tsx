import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { api } from "../../api";
import CommandPalette from "../../components/CommandPalette";
import { createMobileApi } from "../../mobile/api";
import { createMemory } from "../../mobile/MobileApp";
import { DeviceMark, LinkedProvider, useLinked } from "./linked";

vi.mock("../../api", () => ({ api: { lookupNavigation: vi.fn(async () => ({ items: [], has_more: false })),
  searchHistoryMessages: vi.fn(async () => ({ items: [{ session_id: "same", id: "m", title: "本机结果", snippet: "关键词" }], has_more: false })) } }));
afterEach(() => { cleanup(); vi.clearAllMocks(); vi.useRealTimers(); });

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
      messageAnchor: { id: "m", ordinal: 34, requestId: expect.any(Number) } } });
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
