import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { invoke } from "@tauri-apps/api/core";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { api } from "../../api";
import { EVT_SYNCED } from "../../app/routes";
import { viewState } from "../../hooks/useViewState";
import type { ProjectFileRoots } from "../../types";
import { ProjectFilesPane } from "../projects/ProjectFilesPane";
import type { GitStatus } from "./gitApi";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));
vi.mock("../../api", () => ({ api: { listProjectFiles: vi.fn() } }));
const project: ProjectFileRoots = {
  project: { id: "p", name: "示例", git_id: null, name_customized: false, visibility: "normal", created_at: "", updated_at: "" },
  workspace_paths: ["main", "item"].map(id => ({
    id, project_id: "p", canonical_path: "/" + id, git_state: "detected", git_kind: id === "main" ? "main" : "linked", exists: true,
  })),
};
const props = { project, scopeKey: "session:one" };
const file = "src/示例 文件.ts";
const status: GitStatus = {
  branch: "main", head: "abc", upstream: "origin/main", ahead: 1, behind: 2, branches: ["main", "dev"], truncated: false,
  changes: [{ path: file, old_path: null, index: "M", worktree: "M" },
    { path: "new", old_path: null, index: "?", worktree: "?" }],
};
let active: string | null;
let state: GitStatus;
const button = (name: string | RegExp) => screen.getByRole("button", { name }) as HTMLButtonElement;
const click = (name: string | RegExp) => fireEvent.click(button(name));
const calls = vi.mocked(invoke);
const actions = () => calls.mock.calls.filter(([name]) => name === "git_action").map(([, args]) => args);
const sync = async () => { await act(async () => { window.dispatchEvent(new Event(EVT_SYNCED)); }); };
const openChanges = async () => { fireEvent.click(await screen.findByRole("button", { name: "变更" })); };

beforeEach(() => {
  viewState.clear();
  active = null;
  state = status;
  vi.mocked(api.listProjectFiles).mockImplementation(async (_, root, path) => ({
    entries: root === "item" ? [{ name: "isolated", kind: "file" }] : path.length
      ? [{ name: "示例 文件.ts", kind: "file" }] : [{ name: "src", kind: "directory" }], next_cursor: null,
  }));
  calls.mockReset().mockImplementation(async (name, args) => {
    if (name === "list_item_worktrees") return [{ session_id: active, root_id: "item", active: !!active }];
    if (name === "git_status") return { ...state, branch: (args as { rootId: string }).rootId };
    if (name === "git_diff") return { text: "@@ -7 +8 @@\n-old\n+<script>\n", binary: false, truncated: true };
    if (name !== "git_action") throw Error(name);
  });
});
afterEach(cleanup);

it("reads Git only for visible local files and drops late status when changing roots", async () => {
  const page = render(<ProjectFilesPane {...props} reads={api} />);
  await screen.findByText("src");
  expect(calls).not.toHaveBeenCalled();
  page.rerender(<ProjectFilesPane {...props} visible={false} />);
  await sync();
  expect(calls).not.toHaveBeenCalled();
  let resolve!: (value: GitStatus) => void;
  calls.mockImplementation(async (name, args) => {
    if (name === "list_item_worktrees") return [];
    if (name === "git_status" && (args as { rootId: string }).rootId === "main") {
      return new Promise<GitStatus>(done => { resolve = done; });
    }
    return null;
  });
  page.rerender(<ProjectFilesPane {...props} />);
  await waitFor(() => expect(calls).toHaveBeenCalledWith("git_status", { projectId: "p", rootId: "main" }));
  click("工作目录：/main");
  fireEvent.click(screen.getByRole("option", { name: "/item" }));
  await screen.findByRole("button", { name: "isolated" });
  expect(calls).toHaveBeenCalledWith("git_status", { projectId: "p", rootId: "item" });
  await act(async () => resolve(status));
  expect(screen.queryByRole("button", { name: "变更" })).toBeNull();
});

it("marks changed ancestors, separates both sides of a file and requires confirmation for tracked changes", async () => {
  render(<ProjectFilesPane {...props} />);
  await screen.findByRole("button", { name: "变更" });
  const tree = within(screen.getByRole("region", { name: "文件目录" }));
  fireEvent.click(tree.getByTitle("src"));
  const leaf = await tree.findByRole("button", { name: "示例 文件.ts" });
  expect(leaf.textContent).toContain("MM");
  expect(tree.getByTitle("目录有变更")).toBeTruthy();
  click("变更");
  expect(button("当前分支：main").disabled).toBe(true);
  expect(screen.queryByRole("button", { name: "放弃修改 new" })).toBeNull();
  click("查看已暂存差异 " + file);
  expect((await screen.findByText("+<script>")).closest("[data-kind]")?.textContent).toBe("8+<script>");
  expect(screen.getByText("-old").closest("[data-kind]")?.textContent).toBe("7-old");
  expect(calls).toHaveBeenCalledWith("git_diff", { projectId: "p", rootId: "main", path: file, staged: true });
  expect(screen.getByText(/差异过长/)).toBeTruthy();
  calls.mockResolvedValueOnce({ binary: true, text: "", truncated: false });
  click("查看未暂存差异 " + file);
  await screen.findByText(/二进制文件/);
  expect(calls).toHaveBeenCalledWith("git_diff", { projectId: "p", rootId: "main", path: file, staged: false });
  click("放弃修改 " + file);
  click("取消");
  expect(actions()).toEqual([]);
  click("放弃修改 " + file);
  await act(async () => { click("确认放弃"); });
  expect(actions()).toEqual([{ projectId: "p", rootId: "main", input: { action: "discard", head: "abc", path: file } }]);
});

it("follows only this session's active tree, allows manual selection and restores the previous draft after release", async () => {
  active = "another";
  render(<ProjectFilesPane {...props} />);
  await openChanges();
  const draft = () => screen.getByRole("textbox", { name: "提交说明" }) as HTMLTextAreaElement;
  fireEvent.change(draft(), { target: { value: "main draft" } });
  active = "one";
  await sync();
  expect(button("当前分支：item")).toBeTruthy();
  expect(draft().value).toBe("");
  fireEvent.change(draft(), { target: { value: "item draft" } });
  click("目录");
  await screen.findByRole("button", { name: "isolated" });
  expect(screen.queryByRole("button", { name: "src" })).toBeNull();
  click("工作目录：/item");
  fireEvent.click(screen.getByRole("option", { name: "/main" }));
  await sync();
  await openChanges();
  expect(draft().value).toBe("main draft");
  click("工作目录：/main");
  fireEvent.click(screen.getByRole("option", { name: "/item" }));
  await screen.findByRole("button", { name: "当前分支：item" });
  expect(draft().value).toBe("item draft");
  active = null;
  await sync();
  expect(button("当前分支：main")).toBeTruthy();
  expect(draft().value).toBe("main draft");
});

it("refreshes after mutations and preserves the commit draft on rejection", async () => {
  render(<ProjectFilesPane {...props} />);
  await openChanges();
  await act(async () => { click("暂存 new"); });
  await act(async () => { click("取消暂存 " + file); });
  const draft = screen.getByRole("textbox", { name: "提交说明" }) as HTMLTextAreaElement;
  fireEvent.change(draft, { target: { value: "message" } });
  calls.mockRejectedValueOnce("HEAD 已变化");
  await act(async () => { click("提交已暂存"); });
  expect(screen.getByRole("alert").textContent).toContain("HEAD 已变化");
  expect(draft.value).toBe("message");
  state = { ...status, changes: [] };
  await act(async () => { click("提交已暂存"); });
  expect(screen.getByText("工作区干净")).toBeTruthy();
  click("当前分支：main");
  await act(async () => { fireEvent.click(screen.getByRole("option", { name: "dev" })); });
  click("新建分支");
  const field = screen.getByRole("textbox", { name: "分支名称" });
  fireEvent.change(field, { target: { value: "topic" } });
  fireEvent.keyDown(field, { key: "Enter", isComposing: true });
  expect(screen.getByRole("dialog")).toBeTruthy();
  await act(async () => { click("创建并切换"); });
  await act(async () => { click(/拉取/); });
  await act(async () => { click(/推送/); });
  expect(actions()).toEqual([
    { action: "stage", path: "new" }, { action: "unstage", path: file },
    { action: "commit", message: "message" }, { action: "commit", message: "message" },
    { action: "switch", branch: "dev" }, { action: "create", branch: "topic" },
    { action: "pull" }, { action: "push" },
  ].map(input => ({ projectId: "p", rootId: "main", input: { ...input, head: "abc" } })));
});

it("does not offer actions in the main repository while the active directory registration is still loading", async () => {
  const initial = { ...project, workspace_paths: project.workspace_paths.slice(0, 1) };
  const page = render(<ProjectFilesPane {...props} project={initial} />);
  await openChanges();
  active = "one";
  await sync();
  expect(screen.queryByRole("button", { name: "变更" })).toBeNull();
  expect(screen.queryByRole("button", { name: "提交已暂存" })).toBeNull();
  page.rerender(<ProjectFilesPane {...props} />);
  await screen.findByRole("button", { name: "当前分支：item" });
  await act(async () => { click("暂存 new"); });
  expect(actions()).toEqual([{ projectId: "p", rootId: "item", input: { action: "stage", head: "abc", path: "new" } }]);
});

it("starts directly in the assigned root and ignores an older diff when selecting another path", async () => {
  active = "one";
  render(<ProjectFilesPane {...props} />);
  await openChanges();
  expect(calls.mock.calls.filter(([name]) => name === "git_status")).toEqual([
    ["git_status", { projectId: "p", rootId: "item" }],
  ]);
  let finish!: () => void;
  calls.mockImplementationOnce(() => new Promise(resolve => {
    finish = () => resolve({ text: "stale", binary: false, truncated: false });
  }));
  click("查看未暂存差异 " + file);
  calls.mockResolvedValueOnce({ text: "@@ -0,0 +1,600 @@\n" + "+line\n".repeat(599) + "+last", binary: false, truncated: false });
  click("查看未暂存差异 new");
  await screen.findByRole("button", { name: "显示更多差异" });
  expect(screen.queryByText("+last")).toBeNull();
  await act(async () => finish());
  expect(screen.queryByText("stale")).toBeNull();
  click("显示更多差异");
  expect(screen.getByText("+last").closest("[data-kind]")?.textContent).toBe("600+last");
});

it("waits for an explicit project directory and allows a manual switch after registration", async () => {
  const request = {rootId:"item"};
  const files = {scopeKey:"project:p", request};
  const withoutTree = {...project, workspace_paths:project.workspace_paths.slice(0, 1)};
  vi.mocked(api.listProjectFiles).mockClear();
  const page = render(<ProjectFilesPane {...files} project={withoutTree} />);
  await screen.findByText(/该工作目录尚未登记/);
  expect(calls).not.toHaveBeenCalled();
  expect(api.listProjectFiles).not.toHaveBeenCalled();
  page.rerender(<ProjectFilesPane {...files} project={project} />);
  await screen.findByText("isolated");
  expect(calls).toHaveBeenCalledWith("git_status", {projectId:"p",rootId:"item"});
  click("工作目录：/item");
  fireEvent.click(screen.getByRole("option", {name:"/main"}));
  await screen.findByText("src");
  page.rerender(<ProjectFilesPane {...files} project={{...project}} />);
  expect(button("工作目录：/main")).toBeTruthy();
});

it("prefers this session's isolated item to its task directory, ignoring unassigned branches", async () => {
  calls.mockImplementation(async name => name === "list_item_worktrees" ? [
    {session_id:null, root_id:"unknown", item_id:"", active:true},
    {session_ids:["another","one"], root_id:"main", item_id:"", active:true},
    ...(active ? [{session_id:"one",root_id:"item",item_id:"i",active:true}] : []),
  ] : null);
  active = "one";
  render(<ProjectFilesPane {...props} />);
  await screen.findByRole("button", {name:"工作目录：/item"});
  active = null;
  await sync();
  await screen.findByRole("button", {name:"工作目录：/main"});
});

it("opens the requested chat worktree directly, without a write, and counts only actual changed lines", async () => {
  active = "one";
  render(<ProjectFilesPane {...props} request={{ rootId: "main", changes: true }} />);
  await screen.findByRole("button", { name: "查看未暂存差异 " + file });
  expect(calls).toHaveBeenCalledWith("git_status", { projectId: "p", rootId: "main" });
  calls.mockResolvedValueOnce({ binary: false, truncated: false,
    text: "diff --git a/a b/a\n--- a/a\n+++ b/a\n@@ -1,2 +1,3 @@\n keep\n-old\n+new\n+++part of the file\n" });
  click("查看未暂存差异 " + file);
  await screen.findByLabelText("新增 2 行，删除 1 行");
  expect(calls).toHaveBeenCalledWith("git_diff", { projectId: "p", rootId: "main", path: file, staged: false });
  expect(actions()).toEqual([]);
});
