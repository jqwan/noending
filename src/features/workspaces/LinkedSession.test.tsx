import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { api } from "../../api";
import { viewState } from "../../hooks/useViewState";
import { createMobileApi } from "../../mobile/api";
import { createMemory } from "../../mobile/MobileApp";
import type { SessionTaskWork } from "../../mobile/contracts";
import { LinkedProvider } from "./linked";
import LinkedDetail from "./LinkedDetail";

beforeEach(() => { viewState.clear(); localStorage.clear(); });
afterEach(() => { cleanup(); vi.restoreAllMocks(); vi.unstubAllGlobals(); });
function peer(name: string) {
  const origin = "https://" + name + ".lab.ts.net";
  const status = { authorized: true, device_id: "grant" };
  const session = { id: "s", project_id: "p" as string | null, agent: "codex", live: true, title: name };
  const agents: { id: string; project_id: string; name: string }[] = [];
  const taskWork: SessionTaskWork[] = [];
  const call = vi.fn(async (path: string, _body?: unknown, grant?: string): Promise<unknown> => {
    if (path === "/status") return { ...status };
    if (grant !== status.device_id) throw Error("unbound");
    if (path === "/agents") return agents;
    if (path === "/projects") return [{ id: "p", name: "代码" }];
    if (path === "/sessions/s/dispatch-status") return { state: "working", available: false, reason: "已有派工" };
    if (path === "/sessions/s/task-work") return taskWork;
    if (path === "/sessions/s") return { ...session };
    if (path.startsWith("/sessions?")) return [{ ...session }];
    if (path.includes("/messages?")) return { generation: 1, total: 1, tail_ordinal: 1,
      messages: [{ id: "m", ordinal: 1, role: "assistant", content: "历史 " + name }] };
    if (path.includes("/mailbox")) return { items: [], unread: 0, next_cursor: null };
    return [];
  });
  const source = { origin, name, memory: createMemory(),
    api: createMobileApi(<T,>(...args: Parameters<typeof call>) => call(...args) as Promise<T>, origin) };
  return { source, session, agents, taskWork, status, call };
}

it("shows the linked session's active assigned task and item", async () => {
  const a = peer("desk");
  a.taskWork.push({ task_id: "t1", title: "远程验收", status: "active", role: "worker",
    items: [{ id: "i1", title: "检查日志", status: "active", blocked: false, activity_status: "已接单", dispatch_id: "d1" }] });
  const select = setup(a);
  await screen.findByText("历史 desk");
  expect(screen.getByRole("region", { name: "对话信箱" })).toBeTruthy();
  expect(screen.queryByRole("region", { name: "会话信息" })).toBeNull();
  expect(await screen.findByRole("region", { name: "当前任务与事项" })).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: "远程验收" }));
  expect(screen.getByRole("button", { name: "打开事项 检查日志" })).toBeTruthy();
  expect(a.call.mock.calls.some(([path]) => path === "/sessions/s/task-work")).toBe(true);
  select(a, "detail");
  expect(await screen.findByText("工作中 · 已有派工")).toBeTruthy();
});

function setup(a: ReturnType<typeof peer>, ...others: ReturnType<typeof peer>[]) {
  const sources = [a, ...others].map(p => p.source);
  const element = (p: typeof a, entry: "conversation" | "detail" = "conversation") =>
    <LinkedProvider sources={sources}><LinkedDetail navigate={vi.fn()}
      route={{ view: "linked", origin: p.source.origin, target: { kind: "session", id: "s", entry } }} /></LinkedProvider>;
  const page = render(element(a));
  return (p: typeof a, entry?: "conversation" | "detail") => page.rerender(element(p, entry));
}

it("keeps conversation drafts scoped to each device without exposing a remote file panel", async () => {
  const local = vi.spyOn(api, "listProjectFiles");
  const a = peer("desk"), b = peer("lab");
  const open = setup(a,b);
  await screen.findByText("历史 desk");
  fireEvent.change(screen.getByLabelText("消息内容"), {target:{value:"草稿"}});
  open(b);
  await screen.findByText("历史 lab");
  expect(screen.getByLabelText("消息内容")).toHaveProperty("value","");
  open(a);
  await screen.findByText("历史 desk");
  expect(screen.getByLabelText("消息内容")).toHaveProperty("value","草稿");
  expect(screen.queryByRole("button",{name:"文件"})).toBeNull();
  expect(local).not.toHaveBeenCalled();
  for (const p of [a,b]) expect(p.call.mock.calls.some(([path]) => path.includes("/files"))).toBe(false);
});
