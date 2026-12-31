import { api as desktopApi } from "../../api";
import { useState } from "react";
import type { Route } from "../../app/routes";
import LinkedDetail from "./LinkedDetail";
import { boardRows, LinkedEntry, useLinkedItems, type LinkedItem } from "./LinkedItems";
import { sessionDirectory } from "./linked";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { createMobileApi } from "../../mobile/api";
import { MobileError } from "../../mobile/contracts";
import { browserProvider, normalizeOrigin, type ClientProvider } from "./clients";
import WorkspaceHub from "./WorkspaceHub";


const alpha = "https://alpha.lab.ts.net";
const beta = "https://beta.lab.ts.net";
// A web address inside the message is now its own clickable node.
const historyText = (origin: string) => (_: string, el: Element | null) =>
  el?.textContent === "历史 " + origin && !Array.from(el.children).some(child => child.textContent === el.textContent);
const storage = "noending.workspaces.v1";
function source(origin: string) {
  const session = { id: "same", title: "同名会话", agent: "codex", live: true, can_resume: true };
  const status = { authorized: true, device_name: "同名设备", device_id: "device1", history_search: false };
  const call = vi.fn(async (path: string, body?: unknown, _device?: string): Promise<unknown> => {
    if (path === "/status") return { ...status };
    if (path === "/hosts") return [];
    if (path === "/sessions?limit=100" || path === "/running") return [session];
    if (path === "/sessions/same") return session;
    if (path === "/sessions/same/resume") { session.live = true; return { session_id: "same", already_live: false }; }
    if (path.startsWith("/sessions/same/mailbox")) return body ? { message_id: "letter" }
      : { items: [{ id: "letter", reply_required:false,replied:false,sender_session_id:"system", body: "信件预览", created_at: "", read_at: null }],
        total: 1, unread: 1, next_cursor: null };
    if (path.startsWith("/history-search?")) return { items: [
      { id: "found", title: "同名会话", session_id: "same", ordinal: 103, snippet: "早期记录" },
    ], has_more: false };
    if (path.includes("/messages?before_ordinal=")) return { generation: 1, total: 341, tail_ordinal: 341,
      next_before_ordinal: 102, messages: [{ id: "found", ordinal: 103, role: "assistant", content: "被定位消息" }] };
    if (path.includes("/messages?")) return { generation: 1, total: 1, remaining: 0, tail_ordinal: 1,
      messages: [{ id: "m", ordinal: 1, role: "assistant", content: "历史 " + origin }] };
    if (path === "/sessions/same/terminal-message") throw new MobileError("回执丢失", 500);
    if (path.startsWith("/requests/")) return { status: "running" };
    if (path === "/projects") return [{ id: "same", name: "同名项目" }];
    if (path === "/projects/same") return { id: "same", name: "同名项目" };
    return [];
  });
  const api = createMobileApi(<T,>(path: string, body?: unknown, device?: string) => call(path, body, device) as Promise<T>, origin);
  return { call, status, api, session };
}
function Desktop() {
  const [route, navigate] = useState<Route>();
  const sessions = useLinkedItems("session");
  return <><input aria-label="本机草稿" />
    {sessions.map(item => <LinkedEntry key={item.ref_id} item={item} navigate={navigate} mode="list" />)}
    {route?.view === "linked" && <LinkedDetail key={route.origin} route={route} navigate={navigate} />}
  </>;
}
function setup(active = "all", native = false, origins = [alpha, beta]) {
  const a = source(alpha), b = source(beta), local = source("here");
  const provider: ClientProvider = {
    connect: origin => origin === alpha ? a.api : b.api,
    discover: async () => [],
  };
  localStorage.setItem(storage, JSON.stringify(origins));
  localStorage.setItem(storage + ".view", active);
  render(<WorkspaceHub provider={provider} original={local.api} renderLocal={native ?
    ({ picker }) => <div>{picker}<Desktop /></div> : undefined} />);
  return { a, b, local };
}
const button = (name: string | RegExp) => screen.getByRole("button", { name });
async function switchTo(name: RegExp) {
  fireEvent.click(button(/^切换工作区，/));
  fireEvent.click(within(screen.getByRole("dialog")).getByRole("button", { name }));
  await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
}
afterEach(() => { cleanup(); localStorage.clear(); vi.unstubAllGlobals(); });

it("keeps both hostnames visible when workspaces share a device name", async () => {
  setup("all", true, [alpha, "https://alpha.other.ts.net"]);
  await waitFor(() => expect(screen.getAllByText("同名会话")).toHaveLength(2));
  for (const name of ["alpha.lab.ts.net", "alpha.other.ts.net"]) expect(screen.getByLabelText("来自 " + name)).toBeTruthy();
});

it("opens saved peers inline even after a legacy switch and isolates drafts, grants and writes by origin", async () => {
  const { a, b, local } = setup(beta, true);
  const draft = screen.getByLabelText("本机草稿");
  fireEvent.change(draft, { target: { value: "保留" } });
  expect(screen.queryByRole("button", { name: /切换工作区/ })).toBeNull();
  fireEvent.click(await screen.findByLabelText("来自 alpha"));
  await screen.findByText(historyText(alpha));
  fireEvent.change(screen.getByLabelText("消息内容"), { target: { value: "只发甲" } });
  fireEvent.click(screen.getByLabelText("来自 beta"));
  await screen.findByText(historyText(beta));
  expect(screen.getByLabelText("消息内容")).toHaveProperty("value", "");
  fireEvent.click(screen.getByRole("button", { name: /同名会话.*alpha/ }));
  await screen.findByText(historyText(alpha));
  expect(screen.getByLabelText("消息内容")).toHaveProperty("value", "只发甲");
  fireEvent.click(button("发送"));
  await screen.findByText(/回执丢失/);
  expect(a.call.mock.calls.filter(([path]) => path.endsWith("terminal-message"))).toEqual([
    ["/sessions/same/terminal-message", expect.objectContaining({ body: "只发甲" }), "device1"],
  ]);
  expect(b.call.mock.calls.some(([path]) => path.endsWith("terminal-message"))).toBe(false);
  expect(local.call).not.toHaveBeenCalled();
  expect(draft).toHaveProperty("value", "保留");
  fireEvent.click(button("互联工作区"));
  expect(screen.queryByText("全部工作区")).toBeNull();
  fireEvent.click(button(/^移除 alpha/));
  fireEvent.click(button("确认移除"));
  await screen.findByText("此工作区已移除");
  expect(screen.queryByText(historyText(alpha))).toBeNull();
  expect(JSON.parse(localStorage.getItem(storage)!)).toEqual([beta]);
});

it("reads past the first hundred sessions and deduplicates rows moved between pages", async () => {
  const { api } = source(alpha);
  const s = await api.session("same");
  const sessions = vi.fn().mockResolvedValueOnce(Array.from({length: 100}, (_, i) => ({ ...s, id: String(i) })))
    .mockResolvedValueOnce([{ ...s, id: "2" }, s]);
  const result = await sessionDirectory({ ...api, sessions }, () => false);
  expect(result).toHaveLength(101);
  expect(result[result.length - 1]?.id).toBe("same");
  expect(sessions).toHaveBeenLastCalledWith(undefined, 100);
});

it("isolates drafts, lost receipts and pending sends even for identical object IDs", async () => {
  const { a, b } = setup(alpha);
  fireEvent.click(await screen.findByText("同名会话"));
  await screen.findByText(historyText(alpha));
  fireEvent.change(screen.getByLabelText("消息内容"), { target: { value: "只发甲" } });
  fireEvent.click(button("发送"));
  await screen.findByText(/回执丢失/);
  await switchTo(/^beta /);
  fireEvent.click(await screen.findByText("同名会话"));
  await screen.findByText(historyText(beta));
  expect(screen.getByLabelText("消息内容")).toHaveProperty("value", "");
  fireEvent.change(screen.getByLabelText("消息内容"), { target: { value: "只留乙" } });
  await switchTo(/^alpha /);
  await screen.findByText(historyText(alpha));
  expect(screen.getByLabelText("消息内容")).toHaveProperty("value", "只发甲");
  expect(a.call.mock.calls.filter(([p]) => p.endsWith("/terminal-message"))).toEqual([
    ["/sessions/same/terminal-message", expect.objectContaining({ body: "只发甲", delivery: "queue" }), "device1"],
  ]);
  expect(a.call.mock.calls.filter(([p]) => p.startsWith("/requests/"))).toHaveLength(1);
  expect(b.call.mock.calls.some(([p]) => p.startsWith("/requests/") || p.endsWith("/terminal-message"))).toBe(false);
  expect(JSON.stringify(localStorage)).not.toContain("只发甲");
  await switchTo(/^beta /);
  await screen.findByText(historyText(beta));
  expect(screen.getByLabelText("消息内容")).toHaveProperty("value", "只留乙");
});

it("shows remote project sessions without requesting a file root", async () => {
  const { a } = setup(alpha);
  fireEvent.click(await screen.findByRole("button", { name: "项目" }));
  fireEvent.click(await screen.findByText("同名项目"));
  await screen.findByText("项目会话");
  expect(screen.queryByText("项目文件")).toBeNull();
  expect(a.call.mock.calls.some(([path]) => path.includes("/files"))).toBe(false);
});

it("keeps a delayed response and authorization failure out of the new workspace", async () => {
  const { a } = setup(alpha);
  await screen.findByText("同名会话");
  let reject!: (error: Error) => void;
  a.call.mockImplementationOnce(() => new Promise((_, fail) => { reject = fail; }));
  fireEvent.click(screen.getByText("同名会话"));
  await switchTo(/^beta /);
  fireEvent.click(await screen.findByText("同名会话"));
  await screen.findByText(historyText(beta));
  await act(async () => reject(new MobileError("旧请求", 401)));
  expect(screen.queryByText("旧请求")).toBeNull();
  expect(screen.getByText(historyText(beta))).toBeTruthy();
});

it("uses a device generation without bearer credentials, cookies, redirects or fallback to the original host", async () => {
  for (const invalid of ["https://other.net", "https://x@alpha.lab.ts.net", alpha + ":443", alpha + "/api", "http://alpha.lab.ts.net"])
    expect(() => normalizeOrigin(invalid)).toThrow();
  const fetcher = vi.fn().mockResolvedValueOnce(new Response(JSON.stringify({ ok: true, data: [] })));
  vi.stubGlobal("fetch", fetcher);
  const provider = browserProvider(source("here").api);
  await provider.connect(alpha).forDevice!("grant").sessions();
  expect(fetcher).toHaveBeenCalledWith(alpha + "/api/v1/sessions?limit=100", expect.objectContaining({
    redirect: "error", credentials: "omit", cache: "no-store",
    headers: { "X-NoEnding-Client": "v1", "X-NoEnding-Device": "grant" },
  }));
});

it("treats a replaced device in a desktop envelope as an authorization failure", async () => {
  const { unwrap } = await import("../../mobile/api");
  const stale = { ok: false, error: { code: "device_mismatch", message: "已重新授权" } };
  for (const status of [undefined, 401]) {
    expect(() => unwrap(stale, status)).toThrow(expect.objectContaining({ status: 401, code: "device_mismatch" }));
  }
});

it("shows every bound running session using the independent live list", async () => {
  const { a } = setup("all");
  await screen.findAllByText("同名会话");
  fireEvent.click(button("运行中"));
  await screen.findAllByText("同名会话");
  expect(a.call.mock.calls.filter(([path]) => path === "/running")).toHaveLength(1);
});

it("deduplicates valid peers, probes only the marker and opens the chosen workspace", async () => {
  const a = source(alpha), b = source(beta);
  const provider: ClientProvider = {
    connect: vi.fn(origin => origin === alpha ? a.api : b.api),
    discover: async () => [alpha, alpha + "/", "https://bad.example", beta],
  };
  vi.spyOn(a.api, "discover").mockResolvedValue({ service: "noending", version: 1 });
  render(<WorkspaceHub provider={provider} renderLocal={({ picker }) => <>{picker}<Desktop /></>} />);
  fireEvent.click(button("互联工作区"));
  const row = await screen.findByRole("button", { name: /alpha.lab.ts.net/ });
  expect(provider.connect).toHaveBeenCalledTimes(2);
  expect(a.api.discover).toHaveBeenCalledOnce();
  expect(a.call).not.toHaveBeenCalled();
  expect(screen.queryByText(beta)).toBeNull();
  fireEvent.click(row);
  await screen.findByText("同名会话");
  expect(JSON.parse(localStorage.getItem(storage)!)).toEqual([alpha]);
  expect(b.call.mock.calls.every(([path]) => path === "/discover")).toBe(true);
});

it("drops late directory replies on revocation without hiding the other computer", async () => {
  const { a } = setup("local", true);
  await screen.findByLabelText("来自 alpha");
  await screen.findByLabelText("来自 beta");
  let finish!: (rows: never[]) => void;
  const page = vi.spyOn(a.api as { forDevice: NonNullable<typeof a.api.forDevice> }, "forDevice").mockImplementationOnce(() => ({
    ...a.api, sessions: () => new Promise(resolve => { finish = resolve; }),
  }));
  act(() => window.dispatchEvent(new Event("online")));
  await waitFor(() => expect(page).toHaveBeenCalled());
  a.status.authorized = false;
  act(() => window.dispatchEvent(new Event("online")));
  await act(async () => finish([]));
  await waitFor(() => expect(screen.queryByLabelText("来自 alpha")).toBeNull());
  expect(screen.getByLabelText("来自 beta")).toBeTruthy();
});

it("reconnects in place without sending drafts, then clears them if the grant changes", async () => {
  const { a } = setup("local", true, [alpha]);
  fireEvent.click(await screen.findByLabelText("来自 alpha"));
  await screen.findByText(historyText(alpha));
  fireEvent.change(screen.getByLabelText("消息内容"), { target: { value: "未发送" } });
  fireEvent.click(button("引用到输入框"));
  act(() => window.dispatchEvent(new Event("offline")));
  await screen.findByText("暂时无法连接电脑");
  expect(within(screen.getByLabelText("会话聊天")).getByText(historyText(alpha))).toBeTruthy();
  expect(button("发送")).toHaveProperty("disabled", true);
  act(() => window.dispatchEvent(new Event("online")));
  await waitFor(() => expect(screen.queryByText("暂时无法连接电脑")).toBeNull());
  expect(screen.getByLabelText("消息内容")).toHaveProperty("value", "未发送");
  expect(button("查看引用 1").textContent).toBe("历史 " + alpha);
  a.status.device_id = "device2";
  act(() => window.dispatchEvent(new Event("online")));
  await waitFor(() => expect(screen.getByLabelText("消息内容")).toHaveProperty("value", ""));
  expect(screen.queryByRole("button", { name: "查看引用 1" })).toBeNull();
  expect(a.call.mock.calls.some(([path]) => path.endsWith("terminal-message"))).toBe(false);
});

it("keeps the first page if a peer has not upgraded to pagination", async () => {
  const { api } = source(alpha);
  const s = await api.session("same");
  const sessions = vi.fn().mockResolvedValueOnce(Array.from({ length: 100 }, (_, i) => ({ ...s, id: String(i) })))
    .mockRejectedValueOnce(new MobileError("未知参数", 400, "invalid_arguments"));
  expect(await sessionDirectory({ ...api, sessions }, () => false)).toHaveLength(100);
  expect(sessions).toHaveBeenCalledTimes(2);
  sessions.mockReset().mockRejectedValueOnce(new MobileError("旧版不识别接续筛选", 400, "invalid_arguments"))
    .mockResolvedValueOnce([s]);
  expect(await sessionDirectory({ ...api, sessions }, () => false, true)).toEqual([s]);
  expect(sessions.mock.calls).toEqual([[undefined, undefined, true], [undefined, undefined]]);
  sessions.mockReset().mockRejectedValueOnce(new MobileError("撤权", 401, "unauthorized"));
  await expect(sessionDirectory({ ...api, sessions }, () => false, true)).rejects.toThrow("撤权");
  expect(sessions).toHaveBeenCalledTimes(1);
});

it("sorts peer and local cards together without merging identical IDs or changing local order", () => {
  const local = [
    { id: "same", name: "B", updated_at: "2026-02-05", last_activity_at: null, path_count: 2 },
    { id: "other", name: "D", updated_at: "2026-02-03", last_activity_at: null, path_count: 4 },
  ];
  const peer: LinkedItem = {
    ref_id: "peer", kind: "project", title: "A", hint: "", name: "alpha", archived: false, agent: null,
    date: "2026-02-04", project: { id: "same", name: "A", path_count: 3 },
    route: { view: "linked", origin: alpha, target: { kind: "project", id: "same" } },
  };
  expect(boardRows(local, [peer], "recent")).toEqual([local[0], peer, local[1]]);
  expect(boardRows(local, [peer], "paths")).toEqual([local[1], peer, local[0]]);
  expect(boardRows(local, [peer], "name")).toEqual([peer, ...local]);
  expect(local[0].name).toBe("B");
});

it("does not load a desktop directory or open its contents without a bound device", async () => {
  const { a } = setup("local", true, [alpha]);
  fireEvent.click(await screen.findByLabelText("来自 alpha"));
  await screen.findByText(historyText(alpha));
  a.call.mockClear();
  a.status.device_id = "";
  act(() => window.dispatchEvent(new Event("online")));
  await screen.findByText(/目标工作区没有返回设备身份/);
  expect(screen.queryByRole("button", { name: /同名会话/ })).toBeNull();
  expect(screen.queryByText(historyText(alpha))).toBeNull();
  expect(a.call.mock.calls.every(([path]) => path === "/status")).toBe(true);
});

it("uses desktop conversation controls without submitting IME confirmation, repeats or line breaks", async () => {
  const { a } = setup("local", true, [alpha]);
  fireEvent.click(await screen.findByLabelText("来自 alpha"));
  await screen.findByText(historyText(alpha));
  fireEvent.click(button("更多消息操作"));
  fireEvent.click(screen.getByRole("menuitem", { name: "查看完整消息" }));
  const dialog = screen.getByRole("dialog");
  expect(within(dialog).getByText(historyText(alpha))).toBeTruthy();
  fireEvent.click(within(dialog).getByRole("button", { name: "关闭" }));
  expect(screen.getByRole("group", { name: "会话子页" })).toBeTruthy();
  const input = screen.getByLabelText("消息内容");
  expect(screen.queryByRole("button", { name: "添加附件" })).toBeNull();
  const file = new File(["private"], "本机截图.png", { type: "image/png" });
  expect(fireEvent.paste(input, { clipboardData: { files: [file] } })).toBe(false);
  expect(fireEvent.drop(input, { dataTransfer: { files: [file], types: ["Files"] } })).toBe(false);
  expect(screen.queryByRole("group", { name: "随消息发送的内容" })).toBeNull();
  fireEvent.click(button("引用到输入框"));
  expect(input).toHaveProperty("value", "");
  expect(button("查看引用 1").textContent).toBe("历史 " + alpha);
  expect(document.activeElement).toBe(input);
  fireEvent.change(input, { target: { value: "保留草稿" } });
  fireEvent.click(button("收起详情栏"));
  fireEvent.click(button("展开详情栏"));
  expect(within(screen.getByRole("complementary")).getByRole("region", { name: "对话信箱" })).toBeTruthy();
  expect(input).toHaveProperty("value", "保留草稿");
  expect(JSON.stringify(localStorage)).not.toContain("保留草稿");
  const writes = () => a.call.mock.calls.filter(([path]) => path.endsWith("terminal-message"));
  for (const event of [{ isComposing: true }, { keyCode: 229 }, { shiftKey: true }, { repeat: true }])
    fireEvent.keyDown(input, { key: "Enter", ...event });
  expect(writes()).toHaveLength(0);
  fireEvent.keyDown(input, { key: "Enter" });
  await screen.findByText(/回执丢失/);
  expect(writes()).toEqual([["/sessions/same/terminal-message", expect.objectContaining({ body: "> 历史 " + alpha + "\n\n保留草稿" }), "device1"]]);
});

it("removes the directory and session panel when detail verification detects revoked access first", async () => {
  const { a } = setup("local", true, [alpha]);
  fireEvent.click(await screen.findByLabelText("来自 alpha"));
  await screen.findByText(historyText(alpha));
  expect(screen.getByRole("region", { name: "对话信箱" })).toBeTruthy();
  fireEvent.click(button("会话详情"));
  expect(await screen.findByRole("region", { name: "会话信息" })).toBeTruthy();
  expect(within(screen.getByRole("complementary")).getByText("Codex")).toBeTruthy();
  a.status.authorized = false;
  fireEvent.click(button("更多操作"));
  fireEvent.click(await screen.findByRole("menuitem", { name: "重新检测" }));
  await waitFor(() => expect(screen.queryByRole("button", { name: /同名会话/ })).toBeNull());
  expect(screen.queryByRole("region", { name: "会话信息" })).toBeNull();
  expect(screen.queryByRole("region", { name: "对话信箱" })).toBeNull();
  expect(screen.queryByText(historyText(alpha))).toBeNull();
});

it("sends to a resumable peer once and keeps the mailbox separate without remote terminal control", async () => {
  const { a, b } = setup("local", true);
  a.session.live = false;
  fireEvent.click(await screen.findByLabelText("来自 alpha"));
  await screen.findByText(historyText(alpha));
  fireEvent.change(screen.getByLabelText("消息内容"), { target: { value: "接续后发送" } });
  expect(button("聊天").getAttribute("aria-pressed")).toBe("true");
  expect(screen.queryByRole("button", { name: "接续会话" })).toBeNull();
  expect(a.call.mock.calls.some(([, body]) => !!body)).toBe(false);
  fireEvent.click(button("发送"));
  await screen.findByText(/回执丢失/);
  expect(screen.getByLabelText("消息内容")).toHaveProperty("value", "接续后发送");
  expect(a.call.mock.calls.filter(([, body]) => !!body)).toEqual([
    ["/sessions/same/terminal-message", { request_id: expect.any(String), body: "接续后发送",
      delivery: "queue", resume_if_needed: true }, "device1"],
  ]);
  expect(screen.queryByRole("button", { name: /终端/ })).toBeNull();
  fireEvent.click(button("会话详情"));
  fireEvent.click(await screen.findByRole("button", { name: "查看来信：信件预览" }));
  expect(within(screen.getByRole("dialog")).getByText("信件预览")).toBeTruthy();
  const letter = within(screen.getByRole("dialog"));
  letter.getByText("NoEnding");
  expect(letter.queryByText(/发件会话 ID|noending:/)).toBeNull();
  fireEvent.click(within(screen.getByRole("dialog")).getByRole("button", { name: "关闭弹窗" }));
  expect(screen.getByRole("button", { name: "写信" })).toBeTruthy();
  expect(b.call.mock.calls.every(([,body]) => !body)).toBe(true);
  fireEvent.click(button("聊天"));
  await screen.findByText(historyText(alpha));
});

it("ignores legacy control grants and keeps draft and delivery mode across history and details", async () => {
  const { a } = setup("local", true, [alpha]);
  Object.assign(a.status, { allow_terminal_control: true });
  act(() => window.dispatchEvent(new Event("online")));
  fireEvent.click(await screen.findByLabelText("来自 alpha"));
  await screen.findByText(historyText(alpha));
  fireEvent.change(screen.getByLabelText("消息内容"), { target: { value: "从历史继续" } });
  fireEvent.click(button("发送模式：排队发送"));
  expect(screen.queryByRole("button", { name: /终端/ })).toBeNull();
  fireEvent.click(button("会话详情"));
  fireEvent.click(button("聊天"));
  expect(screen.getByLabelText("消息内容")).toHaveProperty("value", "从历史继续");
  expect(button("发送模式：立即插队")).toBeTruthy();
  fireEvent.click(button("发送"));
  await waitFor(() => expect(a.call.mock.calls.filter(([, body]) => !!body)).toEqual([
    ["/sessions/same/terminal-message", expect.objectContaining({ body: "从历史继续", delivery: "steer", resume_if_needed: true }), "device1"],
  ]));
});

it("opens search hits at the verified message without walking the entire remote history", async () => {
  const { a } = setup("local", true, [alpha]);
  a.status.history_search = true;
  act(() => window.dispatchEvent(new Event("online")));
  fireEvent.click(await screen.findByLabelText("来自 alpha"));
  await screen.findByText(historyText(alpha));
  fireEvent.click(button("搜索当前会话"));
  fireEvent.change(screen.getByRole("combobox"), { target: { value: "早期" } });
  fireEvent.click(await screen.findByRole("option", { name: /早期记录/ }));
  const hit = await screen.findByText("被定位消息");
  expect(hit.closest('[aria-current="location"]')).toBeTruthy();
  expect(a.call).toHaveBeenCalledWith(expect.stringMatching(/^\/history-search\?.*session_id=same/), undefined, "device1");
  fireEvent.click(button("跳到最新"));
  await screen.findByText(historyText(alpha));
});

it.each([401, 403])("clears the grant on explicit %i even when the next status check is offline", async code => {
  const { a } = setup("local", true, [alpha]);
  fireEvent.click(await screen.findByLabelText("来自 alpha"));
  await screen.findByText(historyText(alpha));
  fireEvent.change(screen.getByLabelText("消息内容"), { target: { value: "旧授权草稿" } });
  const original = a.call.getMockImplementation()!;
  let revoked = false;
  a.call.mockImplementation(async (...args) => {
    const [path] = args;
    if (path.includes("/messages?")) {
      revoked = true;
      throw new MobileError("拒绝访问", code, "unauthorized");
    }
    if (revoked && path === "/status") throw new MobileError("网络不可用", 0, "network");
    return original(...args);
  });
  act(() => window.dispatchEvent(new Event("online")));
  await screen.findByText("暂时无法连接电脑");
  expect(revoked).toBe(true);
  expect(screen.queryByText(historyText(alpha))).toBeNull();
  expect(screen.queryByLabelText("消息内容")).toBeNull();
  expect(screen.queryByRole("button", { name: /同名会话/ })).toBeNull();
  a.call.mockImplementation(original);
  act(() => window.dispatchEvent(new Event("online")));
  await screen.findByText(historyText(alpha));
  expect(screen.getByLabelText("消息内容")).toHaveProperty("value", "");
});

it("shows overlapping remote updates once and folds them together only after completion", async () => {
  const { a } = setup("local", true, [alpha]);
  Object.assign(a.session, { activity: { state: "working", revision: 1, unread: false } });
  const steps = ["读取资料", "核对数据", "整理结论"];
  const replies = [...steps, "最终结果"];
  const messages = [
    { ordinal: 1, id: "q", role: "user", content: "开始", ts: null },
    ...replies.map((content, i) => ({ ordinal: i + 2, id: "a" + i, role: "assistant", content, ts: null })),
  ];
  let tail = 2;
  const original = a.call.getMockImplementation()!;
  a.call.mockImplementation(async (path, body, device) => {
    if (!path.includes("/messages?")) return original(path, body, device);
    // Replay the previous tail alongside the new message on each poll.
    return { generation: 1, total: tail, tail_ordinal: tail, remaining: 0, messages: messages.slice(tail - 2, tail) };
  });
  fireEvent.click(await screen.findByLabelText("来自 alpha"));
  const chat = within(await screen.findByLabelText("会话聊天"));
  const refresh = () => act(() => window.dispatchEvent(new Event("online")));
  // Count message bodies separately from screen reader announcements.
  const expectOnce = (name: string) => expect(chat.getAllByText(name, { selector: ".body" })).toHaveLength(1);
  for (const [i, reply] of replies.entries()) {
    if (i > 0) {
      tail++;
      refresh();
    }
    await chat.findByText(reply, { selector: ".body" });
    replies.slice(0, i + 1).forEach(expectOnce);
    expect(chat.queryByRole("button", { name: /中间回复/ })).toBeNull();
  }
  Object.assign(a.session, { activity: { state: "completed", revision: 2, unread: true } });
  refresh();
  const toggle = await chat.findByRole("button", { name: "3 条中间回复", expanded: false });
  expect(chat.getAllByRole("button", { name: /中间回复/ })).toHaveLength(1);
  for (const name of steps) expect(chat.queryByText(name, { selector: ".body" })).toBeNull();
  expectOnce("最终结果");
  fireEvent.click(toggle);
  replies.forEach(expectOnce);
  fireEvent.click(button("会话详情"));
  fireEvent.click(button("聊天"));
  const restored = within(await screen.findByLabelText("会话聊天"));
  await restored.findByRole("button", { name: "3 条中间回复", expanded: true });
  for (const reply of replies) expect(restored.getAllByText(reply, { selector: ".body" })).toHaveLength(1);
});

it("sends user mail to the selected linked workspace without terminal input", async () => {
  const { a, b } = setup("local", true);
  a.session.live = false;
  a.session.can_resume = false;
  fireEvent.click(await screen.findByLabelText("来自 alpha"));
  await screen.findByText(historyText(alpha));
  fireEvent.click(button("会话详情"));
  fireEvent.click(await screen.findByRole("button", { name: "写信" }));
  const templates = vi.spyOn(desktopApi, "listScheduleTemplates").mockResolvedValue([
    { id: "t", definition: { name: "补充", description: "外部会话的用户来信", frequency: null } },
  ]);
  const body = screen.getByRole("textbox", { name: "信件正文" });
  fireEvent.change(body, { target: { value: "/补" } });
  fireEvent.click(await screen.findByRole("option", { name: /补充/ }));
  templates.mockRestore();
  expect(body).toHaveProperty("value", "外部会话的用户来信");
  expect(a.call.mock.calls.every(([, body]) => !body)).toBe(true);
  fireEvent.click(screen.getByRole("button", { name: "发信" }));
  await waitFor(() => expect(screen.queryByRole("dialog", { name: "写信" })).toBeNull());
  expect(a.call.mock.calls.filter(([, body]) => !!body)).toEqual([
    ["/sessions/same/mailbox", { request_id: expect.any(String), body: "外部会话的用户来信" }, "device1"],
  ]);
  expect(b.call.mock.calls.every(([, body]) => !body)).toBe(true);
});
