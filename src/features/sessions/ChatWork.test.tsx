import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { invoke } from "@tauri-apps/api/core";
import type { ProjectFileRoots, TerminalSummary } from "../../types";
import { sessionWorkRoute, type SessionTaskWork } from "./SessionTaskWorkPanel";
import ChatWork from "./ChatWork";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));
const task: SessionTaskWork = { task_id: "T", title: "工作区互联", role: "worker", status: "active",
  items: [{ id: "A", title: "自动重连", status: "active", dispatch_id: "D", activity_status: "正在工作", blocked: false }] };
const project: ProjectFileRoots = {
  project: { id: "p", name: "项目", git_id: "git", name_customized: false, visibility: "normal", created_at: "", updated_at: "" },
  workspace_paths: ["main", "item"].map(id => ({
    id, project_id: "p", canonical_path: id === "main" ? "C:\\dev" : "C:\\dev\\feature",
    git_state: "detected", git_kind: id === "main" ? "main" : "linked", exists: true,
  })),
};
const show = vi.fn();
const open = vi.fn();
beforeEach(() => {
  vi.resetAllMocks();
  vi.mocked(invoke).mockResolvedValue({ head: "h", branch: "dev", changes: [{ path: "readme.md", index: "M", worktree: " " }], branches: [] });
});
afterEach(() => { cleanup(); vi.useRealTimers(); });

it("opens work in the correct workspace and preserves the item and dispatch when available", () => {
  render(<ChatWork rows={[task]} open={open} />);
  fireEvent.click(screen.getByText("事项 · 自动重连"));
  fireEvent.click(screen.getByRole("menuitem", { name: /自动重连/ }));
  expect(open).toHaveBeenCalledWith(task, task.items[0]);
  expect(sessionWorkRoute(task, task.items[0])).toMatchObject({
    view: "workstream", workstreamId: "T", itemId: "A", dispatchId: "D",
  });
  expect(invoke).not.toHaveBeenCalled();
});

it("uses the closest registered root rather than some other worktree and never queries a peer's local namesake", async () => {
  vi.useFakeTimers();
  const renderWork = (cwd: string) => <ChatWork local={{ project, cwd, show }} open={open} />;
  const ui = render(renderWork("C:/dev2/somewhere"));
  await act(() => vi.advanceTimersByTimeAsync(300));
  expect(invoke).not.toHaveBeenCalled();
  ui.rerender(renderWork("c:/dev/feature/src"));
  await act(() => vi.advanceTimersByTimeAsync(300));
  expect(invoke).toHaveBeenCalledOnce();
  expect(invoke).toHaveBeenCalledWith("git_status", { projectId: "p", rootId: "item" });
  fireEvent.click(screen.getByLabelText("查看工作树变更，1 个文件"));
  expect(show).toHaveBeenCalledWith("item");
  ui.rerender(<ChatWork open={open} rows={[task]} />);
  fireEvent.focus(window);
  await act(() => vi.advanceTimersByTimeAsync(400));
  expect(invoke).toHaveBeenCalledOnce();
  expect(screen.queryByText("变更 1")).toBeNull();
});

it("shows only native check results and hides them as soon as the next turn starts", () => {
  const terminal: TerminalSummary = { terminal_id: "t", session_id: "s", identity_revision: 3, cwd: null, agent: "codex",
    session_title: "", live: true, exit_code: null, created_at: "",
    activity: { state: "idle", revision: 7, unread: false, checks: [
      { name: "pnpm test", success: false, code: 2 }, { name: "pytest", success: true },
    ] },
  };
  const ui = render(<ChatWork terminal={terminal} open={open} />);
  fireEvent.click(screen.getByText("1 项异常"));
  expect(screen.getByText("失败 · 退出码 2")).toBeTruthy();
  expect(screen.getByText("pytest")).toBeTruthy();
  ui.rerender(<ChatWork terminal={{ ...terminal, activity: { state: "working", revision: 8, unread: false } }} open={open} />);
  expect(screen.queryByText("1 项异常")).toBeNull();
});
