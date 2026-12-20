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

beforeEach(() => { viewState.clear(); localStorage.clear(); });
afterEach(() => { cleanup(); vi.restoreAllMocks(); });
const origin = "https://desk.example.ts.net";
function fixture() {
  const navigate = vi.fn();
  const call = vi.fn(async (path: string, body?: unknown, device?: string): Promise<unknown> => {
    if (device !== "grant") throw Error("unbound");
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
    access: { authorized: true, allow_project_files: true, device_id: "grant", device_name: "desk", pairing_state: "approved" },
    agents: [{ id: "a", name: "行舟", specialty: "图形", project_id: "p2", task_ids: ["t"] }],
    projects: [{ id: "p", name: "代码" }, { id: "p2", name: "行舟" }],
    sessions: [{ id: "s", project_id: "p", agent: "codex", activity: null, archived_at: null,
      last_activity_at: null, live: true, title: "检查工作" }],
    tasks: [{ id: "t", title: "检查", description: "", project_ids: ["p"] }],
  };
  const element = (target: Destination = { kind: "project", id: "p" }) =>
    <LinkedBoardDetail route={{ view: "linked", origin, target }} source={source} navigate={navigate} />;
  return { call, navigate, source, element };
}

it("uses desktop rows and the grant-bound file tree, and drops previews on revocation", async () => {
  const local = vi.spyOn(api, "listProjectFiles");
  const { navigate, element, source, call } = fixture();
  Object.assign(source.access!, { allow_terminal_control: true });
  const board = render(element());
  expect(screen.queryByRole("button", { name: /新建会话|终端/ })).toBeNull();
  fireEvent.click(screen.getByText("检查工作"));
  expect(navigate).toHaveBeenCalledWith({ view: "linked", origin, target: { kind: "session", id: "s", title: "检查工作" } });
  fireEvent.click(await screen.findByRole("button", { name: "文件" }));
  fireEvent.click(await screen.findByRole("button", { name: "board.ts" }));
  const reader = await screen.findByRole("region", { name: "预览内容" });
  expect(local).not.toHaveBeenCalled();
  expect(call).toHaveBeenCalledWith("/projects/p/files", { action: "read", root: "r", path: ["board.ts"] }, "grant");
  source.access = { ...source.access!, allow_project_files: false };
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

it.each([false, true])("shows pending stop checks on collapsed linked items (stop_verified=%s)", async stop_verified => {
  const { element, call } = fixture();
  call.mockResolvedValueOnce({
    id: "t", title: "检查", description: "", items: [{ id: "i", title: "验收互联", description: "" }],
    dispatches: [{ id: "old", item_id: "i", round: 3, target_session_id: "target", active: false,
      delivery: "delivered", feedback: "superseded", stop_verified }],
  });
  render(element({ kind: "task", id: "t" }));
  const item = await screen.findByRole("button", { name: "验收互联" });
  expect(item.getAttribute("aria-expanded")).toBe("false");
  const notice = screen.queryByText(/请核实原执行已停止后再改派/);
  expect(Boolean(notice)).toBe(!stop_verified);
  expect(notice?.closest("[hidden]")).toBeFalsy();
  fireEvent.click(item);
  const state = stop_verified ? "已核实停止" : "须核实原执行已停止";
  expect(screen.getByText("第 3 轮 · 已投递 · 已失效 · " + state + " · target")).toBeTruthy();
});
