import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { createMobileApi } from "../../mobile/api";
import { MobileError } from "../../mobile/contracts";
import { browserProvider, normalizeOrigin, type ClientProvider } from "./clients";
import WorkspaceHub from "./WorkspaceHub";

const alpha = "https://alpha.lab.ts.net";
const beta = "https://beta.lab.ts.net";
const storage = "noending.workspaces.v1";
function source(origin: string) {
  const session = { id: "same", title: "同名会话", agent: "codex", live: true };
  const status = { authorized: true, device_name: "同名设备", device_id: "device1", allow_project_files: true };
  const call = vi.fn(async (path: string, body?: unknown, _device?: string): Promise<unknown> => {
    if (path === "/status") return { ...status };
    if (path === "/hosts") return [];
    if (path === "/sessions?limit=100" || path === "/running") return [session];
    if (path === "/sessions/same") return session;
    if (path.includes("/messages?")) return { generation: 1, total: 1, remaining: 0, tail_ordinal: 1,
      messages: [{ id: "m", ordinal: 1, role: "assistant", content: "历史 " + origin }] };
    if (path === "/sessions/same/terminal-message") throw new MobileError("回执丢失", 500);
    if (path.startsWith("/requests/")) return { status: "running" };
    if (path === "/projects") return [{ id: "same", name: "同名项目" }];
    if (path === "/projects/same") return { id: "same", name: "同名项目" };
    if (path === "/projects/same/files") {
      const { action } = body as { action: string };
      if (action === "roots") return { roots: [{ name: "src", id: "r" }] };
      if (action === "list") return { entries: [{ name: "index.ts", kind: "file" }] };
      return { kind: "text", text: "文件 " + origin };
    }
    return [];
  });
  const api = createMobileApi(<T,>(path: string, body?: unknown, device?: string) => call(path, body, device) as Promise<T>, origin);
  return { call, status, api };
}
function setup(active = "all", native = false, origins = [alpha, beta]) {
  const a = source(alpha), b = source(beta), local = source("here");
  const provider: ClientProvider = {
    local: local.api, connect: origin => origin === alpha ? a.api : b.api,
    discover: async () => [],
  };
  localStorage.setItem(storage, JSON.stringify(origins));
  localStorage.setItem(storage + ".view", active);
  render(<WorkspaceHub provider={provider} original={local.api} renderLocal={native ?
    ({ visible, picker, destination }) => <div hidden={!visible}>{picker}本机页面 {destination?.id}</div> : undefined} />);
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
  expect(await screen.findAllByText("同名会话")).toHaveLength(3);
  for (const name of ["alpha.lab.ts.net", "alpha.other.ts.net"]) {
    expect(screen.getByRole("region", { name })).toBeTruthy();
  }
});

it("routes a native overview selection by origin, preserving the mounted local shell", async () => {
  const { local } = setup("all", true);
  expect(await screen.findAllByText("同名会话")).toHaveLength(3);
  fireEvent.click(within(screen.getByRole("region", { name: "alpha" })).getByText("同名会话"));
  await screen.findByText("历史 " + alpha);
  fireEvent.click(button("设备与连接"));
  const dialog = await screen.findByRole("dialog", { name: "设备与连接" });
  expect(within(dialog).getByText("同名设备")).toBeTruthy();
  fireEvent.click(within(dialog).getByRole("button", { name: "重新检测" }));
  expect(local.call.mock.calls.some(([p]) => p.startsWith("/sessions/same"))).toBe(false);
  await switchTo(/^全部工作区/);
  fireEvent.click(await within(screen.getByRole("region", { name: "本机" })).findByText("同名会话"));
  expect(screen.getByText("本机页面 same")).toBeTruthy();
});

it("isolates drafts, lost receipts and pending sends even for identical object IDs", async () => {
  const { a, b } = setup(alpha);
  fireEvent.click(await screen.findByText("同名会话"));
  await screen.findByText("历史 " + alpha);
  fireEvent.change(screen.getByLabelText("消息内容"), { target: { value: "只发甲" } });
  fireEvent.click(button("发送"));
  await screen.findByText(/回执丢失/);
  await switchTo(/^beta /);
  fireEvent.click(await screen.findByText("同名会话"));
  await screen.findByText("历史 " + beta);
  expect(screen.getByLabelText("消息内容")).toHaveProperty("value", "");
  fireEvent.change(screen.getByLabelText("消息内容"), { target: { value: "只留乙" } });
  await switchTo(/^alpha /);
  await screen.findByText("历史 " + alpha);
  expect(screen.getByLabelText("消息内容")).toHaveProperty("value", "只发甲");
  expect(a.call.mock.calls.filter(([p]) => p.endsWith("/terminal-message"))).toEqual([
    ["/sessions/same/terminal-message", expect.objectContaining({ body: "只发甲", delivery: "queue" }), "device1"],
  ]);
  expect(a.call.mock.calls.filter(([p]) => p.startsWith("/requests/"))).toHaveLength(1);
  expect(b.call.mock.calls.some(([p]) => p.startsWith("/requests/") || p.endsWith("/terminal-message"))).toBe(false);
  expect(JSON.stringify(localStorage)).not.toContain("只发甲");
  await switchTo(/^beta /);
  await screen.findByText("历史 " + beta);
  expect(screen.getByLabelText("消息内容")).toHaveProperty("value", "只留乙");
});

it("resets cached routes and previews when the same device name has a different grant", async () => {
  const { a, b } = setup(alpha);
  fireEvent.click(await screen.findByRole("button", { name: "项目" }));
  fireEvent.click(await screen.findByText("同名项目"));
  fireEvent.click(await screen.findByText("项目文件"));
  fireEvent.click(await screen.findByText(/1 · src/));
  fireEvent.click(await screen.findByText("index.ts"));
  await screen.findByText("文件 " + alpha);
  await switchTo(/^beta /);
  await screen.findByText("同名会话");
  expect(screen.queryByText("文件 " + alpha)).toBeNull();
  expect(b.call.mock.calls.some(([p]) => p.includes("/files"))).toBe(false);
  await switchTo(/^alpha /);
  await screen.findByText("文件 " + alpha);
  a.status.device_id = "device2";
  a.status.allow_project_files = false;
  act(() => window.dispatchEvent(new Event("online")));
  await screen.findByText("同名会话");
  expect(screen.queryByText("文件 " + alpha)).toBeNull();
});

it("keeps a delayed response and authorization failure out of the new workspace", async () => {
  const { a } = setup(alpha);
  await screen.findByText("同名会话");
  let reject!: (error: Error) => void;
  a.call.mockImplementationOnce(() => new Promise((_, fail) => { reject = fail; }));
  fireEvent.click(screen.getByText("同名会话"));
  await switchTo(/^beta /);
  fireEvent.click(await screen.findByText("同名会话"));
  await screen.findByText("历史 " + beta);
  await act(async () => reject(new MobileError("旧请求", 401)));
  expect(screen.queryByText("旧请求")).toBeNull();
  expect(screen.getByText("历史 " + beta)).toBeTruthy();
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
  render(<WorkspaceHub provider={provider} renderLocal={({ picker }) => picker} />);
  fireEvent.click(button(/^切换工作区/));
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
