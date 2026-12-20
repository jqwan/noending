import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { createMobileApi } from "../../mobile/api";
import { MobileError } from "../../mobile/contracts";
import { createMemory } from "../../mobile/MobileApp";
import { viewState } from "../../hooks/useViewState";
import { api } from "../../api";
import type { LinkedSource } from "./linked";
import type { Destination } from "./clients";
import LinkedBoardDetail from "./LinkedBoardDetail";

vi.mock("./LinkedTerminal", () => ({
  default: ({ terminalId, onBound }: { terminalId: string; onBound: (id: string) => void }) =>
    <button onClick={() => onBound("bound")}>{terminalId}</button>,
}));
beforeEach(() => { viewState.clear(); localStorage.clear(); });
afterEach(() => { cleanup(); vi.restoreAllMocks(); });
const origin = "https://desk.example.ts.net";
function fixture() {
  const navigate = vi.fn();
  const launch = vi.fn().mockResolvedValue({ terminal_id: "pty" });
  const call = vi.fn(async (path: string, body?: unknown, device?: string): Promise<unknown> => {
    if (device !== "grant") throw Error("unbound");
    if (path === "/projects/p/launch-tools") return ["codex"];
    if (path === "/projects/p/launch") return launch(body);
    if (path === "/projects/p/files") {
      switch ((body as { action: string }).action) {
        case "roots": return { roots: [{ id: "r", name: "src" }] };
        case "list": return { entries: [{ kind: "file", name: "board.ts" }] };
        case "read": return { kind: "text", revision: "1", text: "remote", size: 6 };
      }
    }
    if (path === "/tasks/t") return { id: "t", title: "检查", description: "", items: [{ id: "i", title: "验收互联", status: "active", details: [] }] };
    throw Error(path);
  });
  const source: LinkedSource = {
    origin, name: "desk", api: createMobileApi(<T,>(...args: Parameters<typeof call>) => call(...args) as Promise<T>, origin),
    grant: "grant", memory: createMemory(), state: "online",
    access: { authorized: true, allow_project_files: true, allow_terminal_control: true, device_id: "grant", device_name: "desk", pairing_state: "approved" },
    agents: [{ id: "a", name: "行舟", specialty: "图形", project_id: "p2", task_ids: ["t"] }],
    projects: [{ id: "p", name: "代码" }, { id: "p2", name: "行舟" }],
    sessions: [{ id: "s", project_id: "p", agent: "codex", activity: null, archived_at: null,
      last_activity_at: null, live: true, title: "检查工作" }],
    tasks: [{ id: "t", title: "检查", description: "", project_ids: ["p"] }],
  };
  const element = (target: Destination = { kind: "project", id: "p" }) =>
    <LinkedBoardDetail route={{ view: "linked", origin, target }} source={source} navigate={navigate} />;
  return { launch, call, navigate, source, element };
}

it("uses desktop rows and the grant-bound file tree, and drops previews on revocation", async () => {
  const local = vi.spyOn(api, "listProjectFiles");
  const { navigate, element, source, call } = fixture();
  const board = render(element());
  fireEvent.click(screen.getByText("检查工作"));
  expect(navigate).toHaveBeenCalledWith({ view: "linked", origin, target: { kind: "session", id: "s", title: "检查工作" } });
  fireEvent.click(await screen.findByRole("button", { name: "文件" }));
  fireEvent.click(await screen.findByRole("button", { name: "board.ts" }));
  const reader = await screen.findByRole("region", { name: "预览内容" });
  expect(local).not.toHaveBeenCalled();
  expect(call).toHaveBeenCalledWith("/projects/p/files", { action: "read", root: "r", path: ["board.ts"] }, "grant");
  source.access = { ...source.access!, allow_project_files: false, allow_terminal_control: false };
  board.rerender(element());
  expect(reader.isConnected).toBe(false);
  expect(screen.queryByRole("button", { name: "新建会话" })).toBeNull();
  fireEvent.click(screen.getByText("检查"));
  expect(navigate).toHaveBeenLastCalledWith({ view: "linked", origin, target: { kind: "task", id: "t", title: "检查" } });
  board.rerender(element({ kind: "task", id: "t" }));
  await screen.findByText("验收互联");
  board.rerender(element({ kind: "agent", id: "a" }));
  await screen.findByText("图形");
  expect(screen.getByText("检查")).toBeTruthy();
  expect(call.mock.calls.some(([path]) => path.includes("p2"))).toBe(false);
});

it("opens creation directly from the board only for authorized non-agent projects", async () => {
  const { element, source, call } = fixture();
  const board = render(element({ kind: "project", id: "p2", create: true }));
  expect(screen.queryByRole("dialog")).toBeNull();
  expect(call).not.toHaveBeenCalled();
  source.access = { ...source.access!, allow_terminal_control: false };
  board.rerender(element({ kind: "project", id: "p", create: true }));
  expect(screen.queryByRole("dialog")).toBeNull();
  expect(call.mock.calls.some(([path]) => path.endsWith("/launch-tools"))).toBe(false);
  source.access = { ...source.access!, allow_terminal_control: true };
  board.rerender(element({ kind: "project", id: "p", create: true }));
  await screen.findByRole("button", { name: "运行工具：Codex" });
  expect(screen.getByRole("dialog", { name: "新建会话" })).toBeTruthy();
});

it("reuses the exact launch after a lost response, then opens only the bound remote session", async () => {
  const { element, launch, navigate } = fixture();
  launch.mockRejectedValueOnce(new MobileError("timeout", 0));
  render(element());
  fireEvent.click(screen.getByRole("button", { name: "新建会话" }));
  await screen.findByRole("button", { name: "运行工具：Codex" });
  fireEvent.change(screen.getByLabelText("首条消息"), { target: { value: "任务 A" } });
  fireEvent.click(screen.getByRole("button", { name: "打开终端" }));
  fireEvent.click(await screen.findByRole("button", { name: "重试原请求" }));
  await waitFor(() => expect(launch).toHaveBeenCalledTimes(2));
  expect(launch.mock.calls[0]).toEqual([{ agent: "codex", prompt: "任务 A", request_id: expect.any(String) }]);
  expect(launch.mock.calls[1]).toEqual(launch.mock.calls[0]);
  fireEvent.click(await screen.findByText("pty"));
  expect(navigate).toHaveBeenCalledWith({ view: "linked", origin, target: { kind: "session", id: "bound", entry: "terminal" } });
});


it("invalidates only the grant that issued a denied preview request", async () => {
  const { source, element, call } = fixture();
  source.onGrantChange = vi.fn();
  render(element());
  fireEvent.click(await screen.findByRole("button", { name: "文件" }));
  const file = await screen.findByRole("button", { name: "board.ts" });
  call.mockRejectedValueOnce(new MobileError("拒绝", 403));
  fireEvent.click(file);
  await waitFor(() => expect(source.onGrantChange).toHaveBeenCalledWith("grant"));
  expect(screen.queryByRole("button", { name: "文件" })).toBeNull();
});
