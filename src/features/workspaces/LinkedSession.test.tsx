import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { api } from "../../api";
import { viewState } from "../../hooks/useViewState";
import { createMobileApi } from "../../mobile/api";
import { MobileError, type FileRequest } from "../../mobile/contracts";
import { createMemory } from "../../mobile/MobileApp";
import { LinkedProvider } from "./linked";
import LinkedDetail from "./LinkedDetail";

beforeEach(() => { viewState.clear(); localStorage.clear(); });
afterEach(() => { cleanup(); vi.restoreAllMocks(); vi.unstubAllGlobals(); });
const button = (name: string) => screen.getByRole("button", { name });
const files = () => fireEvent.click(button("文件"));
const refresh = () => act(async () => { window.dispatchEvent(new Event("online")); });

function peer(name: string) {
  const origin = "https://" + name + ".lab.ts.net";
  const status = { authorized: true, device_id: "grant", allow_project_files: true };
  const session = { id: "s", project_id: "p" as string | null, agent: "codex", live: true, title: name };
  const agents: { id: string; project_id: string; name: string }[] = [];
  const roots = vi.fn(async (): Promise<unknown> => ({ roots: [{ id: "r", name: "src" }] }));
  const read = vi.fn(async (): Promise<unknown> => ({ kind: "text", revision: "1", text: name, size: name.length }));
  const call = vi.fn(async (path: string, body?: unknown, grant?: string): Promise<unknown> => {
    if (path === "/status") return { ...status };
    if (grant !== status.device_id) throw Error("unbound");
    if (path === "/agents") return agents;
    if (path === "/projects") return [{ id: "p", name: "代码" }];
    if (path === "/sessions/s") return { ...session };
    if (path.startsWith("/sessions?")) return [{ ...session }];
    if (path.includes("/messages?")) return { generation: 1, total: 1, tail_ordinal: 1,
      messages: [{ id: "m", ordinal: 1, role: "assistant", content: "历史 " + name }] };
    if (path.includes("/mailbox")) return { items: [], unread: 0, next_cursor: null };
    if (path === "/projects/p/files") {
      switch ((body as FileRequest).action) {
        case "roots": return roots();
        case "list": return { entries: [{ kind: "file", name: "index.ts" }] };
        case "read": return read();
      }
    }
    return [];
  });
  const source = { origin, name, memory: createMemory(),
    api: createMobileApi(<T,>(...args: Parameters<typeof call>) => call(...args) as Promise<T>, origin) };
  return { source, session, agents, status, call, roots, read };
}

function setup(a: ReturnType<typeof peer>, ...others: ReturnType<typeof peer>[]) {
  const sources = [a, ...others].map(p => p.source);
  const element = (p: typeof a, entry: "conversation" | "detail" = "conversation") =>
    <LinkedProvider sources={sources}><LinkedDetail navigate={vi.fn()}
      route={{ view: "linked", origin: p.source.origin, target: { kind: "session", id: "s", entry } }} /></LinkedProvider>;
  const page = render(element(a));
  return (p: typeof a, entry?: "conversation" | "detail") => page.rerender(element(p, entry));
}

it("shares the read-only tab between history and details and isolates equal IDs across devices", async () => {
  const local = vi.spyOn(api, "listProjectFiles");
  const localRead = vi.spyOn(api, "readProjectFile");
  const a = peer("desk"), b = peer("lab");
  const open = setup(a, b);
  await screen.findByText("历史 desk");
  const input = screen.getByLabelText("消息内容");
  fireEvent.change(input, { target: { value: "草稿" } });
  files();
  fireEvent.click(await screen.findByRole("button", { name: "index.ts" }));
  const preview = await screen.findByRole("region", { name: "预览内容" });
  expect(preview.textContent).toContain("desk");
  expect(a.call).toHaveBeenCalledWith("/projects/p/files", { action: "read", root: "r", path: ["index.ts"] }, "grant");
  fireEvent.click(button("资料"));
  expect(input).toHaveProperty("value", "草稿");
  files();
  open(a, "detail");
  expect(button("文件").getAttribute("aria-pressed")).toBe("true");
  expect(screen.getByRole("region", { name: "预览内容" })).toBe(preview);
  open(b);
  await screen.findByText("历史 lab");
  expect(preview.isConnected).toBe(false);
  files();
  fireEvent.click(await screen.findByRole("button", { name: "index.ts" }));
  expect((await screen.findByRole("region", { name: "预览内容" })).textContent).toContain("lab");
  expect(local).not.toHaveBeenCalled();
  expect(localRead).not.toHaveBeenCalled();
  b.status.allow_project_files = false;
  await refresh();
  await screen.findByText("未获文件预览权限");
  expect(screen.queryByRole("region", { name: "预览内容", hidden: true })).toBeNull();
  expect(screen.queryByText("index.ts")).toBeNull();
});

it.each(["未关联项目", "未获文件预览权限", "智能体档案项目不支持文件预览"])("shows %s without any file calls", async title => {
  const a = peer("desk");
  if (title === "未关联项目") a.session.project_id = null;
  else if (title === "未获文件预览权限") a.status.allow_project_files = false;
  else a.agents.push({ id: "a", name: "档案", project_id: "p" });
  setup(a);
  await screen.findByText("历史 desk");
  files();
  await screen.findByText(title);
  expect(screen.queryByRole("button", { name: "重试" })).toBeNull();
  expect(a.call.mock.calls.some(([path]) => path.endsWith("/files"))).toBe(false);
});

it("keeps the selected tab while loading, retries a transient failure and distinguishes an empty directory", async () => {
  const a = peer("desk");
  let reject!: (reason: Error) => void;
  a.roots.mockImplementationOnce(() => new Promise((_, fail) => { reject = fail; }))
    .mockResolvedValueOnce({ roots: [] });
  setup(a);
  await screen.findByText("历史 desk");
  files();
  await screen.findByText("正在读取工作目录…");
  reject(new MobileError("private path", 503));
  await screen.findByText("暂时无法读取工作目录");
  expect(screen.queryByText("private path")).toBeNull();
  fireEvent.click(button("重试"));
  await screen.findByText("暂无可预览目录");
  expect(button("文件").getAttribute("aria-pressed")).toBe("true");
  expect(a.roots).toHaveBeenCalledTimes(2);
  expect(screen.queryByRole("button", { name: "重试" })).toBeNull();
});

it("never mounts late roots after file permission is withdrawn", async () => {
  const a = peer("desk");
  let finish!: (value: unknown) => void;
  a.roots.mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }));
  setup(a);
  await screen.findByText("历史 desk");
  files();
  await waitFor(() => expect(a.roots).toHaveBeenCalledOnce());
  a.status.allow_project_files = false;
  await refresh();
  await screen.findByText("未获文件预览权限");
  await act(async () => finish({ roots: [{ id: "r", name: "src" }] }));
  expect(a.call.mock.calls.filter(([path]) => path.endsWith("/files"))).toHaveLength(1);
  expect(screen.queryByText("src")).toBeNull();
});

it("remembers the selected tab in the narrow drawer without changing the wide preference", async () => {
  let resize!: (width: number) => void;
  vi.stubGlobal("ResizeObserver", class {
    constructor(private measure: () => void) {}
    observe(node: HTMLElement) {
      if (!node.classList.contains("detail-workspace")) return;
      resize = width => {
        Object.defineProperty(node, "clientWidth", { configurable: true, value: width });
        act(() => this.measure());
      };
    }
    disconnect() {}
  });
  setup(peer("desk"));
  await screen.findByText("历史 desk");
  resize(680);
  expect(screen.queryByRole("complementary")).toBeNull();
  fireEvent.click(button("展开详情栏"));
  files();
  await screen.findByRole("button", { name: "index.ts" });
  fireEvent.click(button("收起详情栏"));
  fireEvent.click(button("展开详情栏"));
  expect(button("文件").getAttribute("aria-pressed")).toBe("true");
  fireEvent.click(button("收起详情栏"));
  resize(900);
  expect(button("文件").getAttribute("aria-pressed")).toBe("true");
  expect(screen.getByRole("separator", { name: "详情栏宽度" })).toBeTruthy();
});
