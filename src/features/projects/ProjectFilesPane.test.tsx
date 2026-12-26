import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { api } from "../../api";
import { DetailLayout, DetailPanelProvider } from "../../components/DetailLayout";
import { copyToClipboard } from "../../components/common";
import PageHeader, { PageHeaderHost } from "../../layout/PageHeader";
import { useSessionFiles } from "../sessions/useSessionFiles";
import { viewState } from "../../hooks/useViewState";
import type { ProjectFilePreview, ProjectFileRoots } from "../../types";
import { ProjectFilesPane } from "./ProjectFilesPane";

vi.mock("../git/gitApi", () => ({ gitApi: { status: vi.fn().mockResolvedValue(null) } }));
vi.mock("./itemWorktrees", () => ({ listItemWorktrees: vi.fn().mockResolvedValue([]) }));
vi.mock("../../api", () => ({
  api: { getProjectFileRoots: vi.fn(), listProjectFiles: vi.fn(), readProjectFile: vi.fn(), getProjectFileRevision: vi.fn(), locateProjectFile: vi.fn() },
}));
vi.mock("../../components/common", async importOriginal => {
  const actual = await importOriginal<typeof import("../../components/common")>();
  return { ...actual, copyToClipboard: vi.fn().mockResolvedValue(true) };
});

const project: ProjectFileRoots = {
  project: { id: "p1", name: "示例", git_id: null, name_customized: false, visibility: "normal", created_at: "", updated_at: "" },
  workspace_paths: [{ id: "main", project_id: "p1", canonical_path: "/main/repo", exists: true, git_kind: "main", git_state: "detected" },
    { id: "linked", project_id: "p1", canonical_path: "/linked/repo", exists: true, git_kind: "linked", git_state: "detected" }],
};
const preview = (text: string, truncated = false): ProjectFilePreview => ({
  revision: "before", kind: "text", text, size: text.length, truncated,
});

beforeEach(() => {
  viewState.clear();
  vi.mocked(api.listProjectFiles).mockReset().mockResolvedValue({ entries: [], next_cursor: null });
  vi.mocked(api.getProjectFileRevision).mockReset().mockResolvedValue("before");
  vi.mocked(api.readProjectFile).mockReset().mockResolvedValue(preview(""));
  vi.mocked(api.locateProjectFile).mockReset().mockResolvedValue([]);
  vi.mocked(copyToClipboard).mockClear();
});
afterEach(() => { cleanup(); vi.unstubAllGlobals(); });

function SessionPage({ id, terminal, connecting }: { id: string; terminal?: boolean; connecting?: boolean }) {
  const files = useSessionFiles(connecting ? null : id, project.project.id, null);
  return <DetailPanelProvider kind={terminal ? "terminal" : "session"} fileContext={files}
    connectingSessionId={connecting ? id : undefined}>
    <PageHeader title={id} />
    <DetailLayout panel={<span>资料内容</span>}>正文</DetailLayout>
  </DetailPanelProvider>;
}

it("keeps a reader across session subpages, hiding it until the terminal confirms its binding", async () => {
  vi.mocked(api.getProjectFileRoots).mockReset().mockResolvedValueOnce(project)
    .mockImplementation(() => new Promise(() => {}));
  vi.mocked(api.listProjectFiles).mockResolvedValue({ entries: [{ name: "a.ts", kind: "file" }], next_cursor: null });
  vi.mocked(api.readProjectFile).mockResolvedValue(preview("当前会话的文件"));
  const page = render(<PageHeaderHost><SessionPage key="overview" id="one" /></PageHeaderHost>);
  fireEvent.click(await screen.findByRole("button", { name: "文件" }));
  fireEvent.click(await screen.findByRole("button", { name: "a.ts" }));
  const reader = await screen.findByRole("region", { name: "预览内容" });
  reader.scrollTop = 120;
  fireEvent.scroll(reader);
  const listCalls = vi.mocked(api.listProjectFiles).mock.calls.length;
  page.rerender(<PageHeaderHost><SessionPage key="chat" id="one" /></PageHeaderHost>);
  expect(screen.getByRole("region", { name: "预览内容" })).toBe(reader);
  page.rerender(<PageHeaderHost><SessionPage key="terminal" terminal id="one" connecting /></PageHeaderHost>);
  expect(reader.isConnected).toBe(true);
  expect(screen.queryByRole("region", { name: "预览内容" })).toBeNull();
  expect(screen.queryByRole("button", { name: "文件" })).toBeNull();
  page.rerender(<PageHeaderHost><SessionPage key="terminal" terminal id="one" /></PageHeaderHost>);
  expect(screen.getByRole("region", { name: "预览内容" })).toBe(reader);
  expect(reader.scrollTop).toBe(120);
  fireEvent.click(screen.getByRole("button", { name: "收起详情栏" }));
  expect(screen.queryByRole("button", { name: "浏览文件" })).toBeNull();
  expect(screen.queryByRole("region", { name: "预览内容" })).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "展开详情栏" }));
  expect(screen.getByRole("button", { name: "文件" }).getAttribute("aria-pressed")).toBe("true");
  expect(screen.getByRole("region", { name: "预览内容" })).toBe(reader);
  expect(reader.scrollTop).toBe(120);
  expect(api.listProjectFiles).toHaveBeenCalledTimes(listCalls);
  expect(api.readProjectFile).toHaveBeenCalledTimes(1);
  page.rerender(<PageHeaderHost><SessionPage key="terminal" terminal id="two" /></PageHeaderHost>);
  expect(reader.isConnected).toBe(false);
  expect(screen.queryByRole("region", { name: "预览内容" })).toBeNull();
});

it.each(["project", "session"])("keeps the loaded %s file view ready across detail tab switches", async kind => {
  vi.mocked(api.listProjectFiles).mockResolvedValue({ entries: [{ name: "a.ts", kind: "file" }], next_cursor: null });
  vi.mocked(api.readProjectFile).mockResolvedValue(preview(Array.from({ length: 160 }, (_, i) => "Row " + i).join("\n")));
  let measure!: () => void;
  vi.stubGlobal("ResizeObserver", class {
    constructor(private notify: () => void) {}
    observe(node: HTMLElement) { if (node.classList.contains("project-files-content")) measure = this.notify; }
    disconnect() {}
  });
  render(<DetailPanelProvider kind={kind} fileContext={{ project, scopeKey: kind + ":1" }}>
    <DetailLayout panel={<input aria-label="详情草稿" />}>正文</DetailLayout>
  </DetailPanelProvider>);
  const files = screen.getByRole("button", { name: "文件" });
  expect(api.listProjectFiles).not.toHaveBeenCalled();
  fireEvent.click(files);
  fireEvent.click(await screen.findByRole("button", { name: "a.ts" }));
  const content = await screen.findByRole("region", { name: "预览内容" });
  content.scrollTop = 1600;
  fireEvent.scroll(content);
  expect(within(content).getByRole("button", { name: "第 81 行" })).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: "资料" }));
  expect(screen.queryByRole("region", { name: "预览内容" })).toBeNull();
  expect(screen.queryByRole("button", { name: "打开路径" })).toBeNull();
  expect(screen.getByRole("textbox", { name: "详情草稿" })).toBeTruthy();
  // display:none 时隐藏区域的 scrollTop 读数为零，不能据此切换到文件开头。
  content.scrollTop = 0;
  fireEvent.scroll(content);
  act(() => measure());

  fireEvent.click(files);
  expect(screen.queryByRole("region", { name: "预览内容" })).toBe(content);
  expect(within(content).getByRole("button", { name: "第 81 行" })).toBeTruthy();

  // 快速切换时，滚动事件和尺寸通知都可能来不及在隐藏前送达。
  Object.defineProperty(content, "clientHeight", { value: 260 });
  content.scrollTop = 2400;
  fireEvent.click(screen.getByRole("button", { name: "资料" }));
  await act(async () => { fireEvent.click(files); });
  expect(within(content).getByRole("button", { name: "第 121 行" })).toBeTruthy();
  expect(api.listProjectFiles).toHaveBeenCalledTimes(1);
  expect(api.readProjectFile).toHaveBeenCalledTimes(1);
  fireEvent.click(screen.getByRole("button", { name: "关闭文件预览" }));
  expect(content.isConnected).toBe(false);
});

it("keeps a scrolled directory in place and releases it when the session changes", async () => {
  const page = (scopeKey: string) => <DetailPanelProvider kind="session" fileContext={{ project, scopeKey }}>
    <DetailLayout panel="详情内容">正文</DetailLayout>
  </DetailPanelProvider>;
  const { rerender } = render(page("session:one"));
  const files = screen.getByRole("button", { name: "文件" });
  fireEvent.click(files);
  await screen.findByText("空目录");
  const tree = screen.getByRole("region", { name: "文件目录" });
  tree.scrollTop = 840;
  fireEvent.click(screen.getByRole("button", { name: "资料" }));
  fireEvent.click(files);
  expect(document.activeElement).toBe(files);
  expect(screen.getByRole("region", { name: "文件目录" })).toBe(tree);
  fireEvent.click(screen.getByRole("button", { name: "资料" }));
  rerender(page("session:two"));
  expect(tree.isConnected).toBe(false);
  expect(api.listProjectFiles).toHaveBeenCalledTimes(1);
});

it("reads project roots and directory pages on demand and never sends an unavailable entry for preview", async () => {
  vi.mocked(api.listProjectFiles).mockImplementation(async (_project, root, path, cursor) => {
    if (root === "linked") throw Error("工作目录已不存在");
    if (path.length) return { entries: [], next_cursor: null };
    if (cursor) return { entries: [{ name: ".env.example", kind: "file" }, { name: "outside", kind: "unavailable" }], next_cursor: null };
    return { entries: [{ name: "src", kind: "directory" }, { name: ".env.example", kind: "file" }], next_cursor: "page2" };
  });
  vi.mocked(api.readProjectFile).mockResolvedValue(preview("😀 text only <script>\n  second line", true));
  render(<ProjectFilesPane project={project} scopeKey="project:p1" />);
  const tree = within(screen.getByRole("region", { name: "文件目录" }));
  fireEvent.click(await tree.findByRole("button", { name: ".env.example" }));
  const content = await screen.findByRole("region", { name: "预览内容" });
  expect(content.textContent).toContain("😀 text only <script>");
  expect(content.querySelector("script")).toBeNull();
  expect(screen.getByText("显示文件开头，后续内容已截断。")).toBeTruthy();
  expect(api.readProjectFile).toHaveBeenCalledWith("p1", "main", [".env.example"]);

  fireEvent.click(tree.getByRole("button", { name: "加载更多" }));
  expect(await tree.findByText("outside")).toBeTruthy();
  expect(tree.queryByRole("button", { name: "outside" })).toBeNull();
  expect(tree.getAllByRole("button", { name: ".env.example" })).toHaveLength(1);
  expect(api.listProjectFiles).toHaveBeenLastCalledWith("p1", "main", [], "page2");

  const folder = tree.getByRole("button", { name: "src" });
  expect(folder.getAttribute("aria-expanded")).toBe("false");
  fireEvent.click(folder);
  expect(await tree.findByText("空目录")).toBeTruthy();
  expect(api.listProjectFiles).toHaveBeenLastCalledWith("p1", "main", ["src"], null);

  fireEvent.click(tree.getByRole("button", { name: "/linked/repo" }));
  expect((await screen.findByRole("alert")).textContent).toContain("工作目录已不存在");
  expect(api.listProjectFiles).toHaveBeenLastCalledWith("p1", "linked", [], null);
  expect(screen.getByRole("region", { name: "预览内容" })).toBe(content);
  expect(api.readProjectFile).toHaveBeenCalledTimes(1);
});

it("scrolls to requested and searched lines, goes back across files, and copies the resolved position", async () => {
  vi.mocked(api.listProjectFiles).mockResolvedValue({ entries: [{ name: "a.ts", kind: "file" }, { name: "b.ts", kind: "file" }], next_cursor: null });
  const text = Array.from({ length: 200 }, (_, i) => i === 108 || i === 179 ? "  Needle" : `Line ${i + 1}`).join("\n");
  vi.mocked(api.readProjectFile).mockImplementation(async (_project, _root, path) => preview(path[0] === "a.ts" ? text : "short"));
  vi.mocked(api.locateProjectFile).mockResolvedValue([{ rootId: "main", path: ["a.ts"] }]);
  const { rerender } = render(<ProjectFilesPane project={project} scopeKey="session:1" cwd="/main/repo"
    request={{ sequence: 1, text: "a.ts:110:3" }} />);
  const region = await screen.findByRole("region", { name: "预览内容" });
  expect(await within(region).findByRole("button", { name: "第 110 行", current: "location" })).toBeTruthy();
  expect(region.scrollTop).toBeGreaterThan(2000);
  expect(region.querySelectorAll(".project-files-line").length).toBeLessThan(40);
  expect(api.locateProjectFile).toHaveBeenCalledWith("p1", "a.ts", "/main/repo");
  fireEvent.click(screen.getByRole("button", { name: "复制位置" }));
  expect(copyToClipboard).toHaveBeenLastCalledWith("/main/repo/a.ts:110:3");
  rerender(<ProjectFilesPane project={{ ...project, workspace_paths: [project.workspace_paths[0]] }} scopeKey="session:1" cwd="/main/repo" />);
  fireEvent.click(screen.getByRole("button", { name: "复制位置" }));
  expect(copyToClipboard).toHaveBeenLastCalledWith("a.ts:110:3");

  fireEvent.click(screen.getByRole("button", { name: "跳到行" }));
  const lineInput = screen.getByRole("textbox", { name: "行号或行列" });
  fireEvent.change(lineInput, { target: { value: "1000" } });
  fireEvent.click(screen.getByRole("button", { name: "跳转" }));
  expect(screen.getByRole("alert").textContent).toContain("200 行");
  fireEvent.change(lineInput, { target: { value: "150:2" } });
  fireEvent.click(screen.getByRole("button", { name: "跳转" }));
  expect(await within(region).findByRole("button", { name: "第 150 行", current: "location" })).toBeTruthy();
  expect(region.scrollTop).toBeGreaterThan(2750);

  fireEvent.keyDown(region, { key: "f", ctrlKey: true });
  const find = screen.getByRole("searchbox", { name: "查找文本" });
  fireEvent.change(find, { target: { value: "needle" } });
  expect(screen.getByText("1 / 2")).toBeTruthy();
  expect(await within(region).findByRole("button", { name: "第 109 行", current: "location" })).toBeTruthy();
  fireEvent.keyDown(find, { key: "Enter" });
  expect(screen.getByText("2 / 2")).toBeTruthy();
  expect(await within(region).findByRole("button", { name: "第 180 行", current: "location" })).toBeTruthy();
  const priorScroll = region.scrollTop;
  fireEvent.keyDown(find, { key: "Escape" });
  expect(screen.queryByRole("searchbox", { name: "查找文本" })).toBeNull();

  fireEvent.click(screen.getByRole("button", { name: "b.ts" }));
  expect(await screen.findByRole("heading", { name: "b.ts" })).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: "返回上一位置" }));
  const returned = await screen.findByRole("region", { name: "预览内容" });
  expect(await within(returned).findByRole("button", { name: "第 180 行", current: "location" })).toBeTruthy();
  expect(returned.scrollTop).toBe(priorScroll);

  rerender(<ProjectFilesPane project={project} scopeKey="session:1"
    request={{ sequence: 2, text: "a.ts:300", cwd: null }} />);
  expect(await screen.findByText("请求的第 300 行超出当前预览的 200 行。")).toBeTruthy();
  expect(api.locateProjectFile).toHaveBeenLastCalledWith("p1", "a.ts", null);
});

it("opens the session working directory and restores explicit tree and reading state at their own scopes", async () => {
  vi.mocked(api.listProjectFiles).mockImplementation(async (_id, root, path) => ({
    entries: path.length ? [{ name: "inner.ts", kind: "file" }]
      : [{ name: root === "linked" ? "tools" : "src", kind: "directory" }, { name: "root.txt", kind: "file" }],
    next_cursor: null,
  }));
  const text = Array.from({ length: 120 }, (_, i) => `Row ${i + 1}`).join("\n");
  vi.mocked(api.readProjectFile).mockResolvedValue(preview(text));
  const first = render(<ProjectFilesPane project={project} scopeKey="session:a" cwd="/linked/repo/tools" />);
  expect(await screen.findByRole("button", { name: "inner.ts" })).toBeTruthy();
  expect(api.listProjectFiles).toHaveBeenCalledWith("p1", "linked", ["tools"], null);
  expect(api.listProjectFiles).not.toHaveBeenCalledWith("p1", "main", [], null);
  fireEvent.click(screen.getByRole("button", { name: "root.txt" }));
  const content = await screen.findByRole("region", { name: "预览内容" });
  content.scrollTop = 1450;
  fireEvent.scroll(content);
  fireEvent.click(screen.getByRole("button", { name: "tools" }));
  expect(screen.getByRole("button", { name: "tools" }).getAttribute("aria-expanded")).toBe("false");
  first.unmount();

  const second = render(<ProjectFilesPane project={project} scopeKey="session:b" cwd="/linked/repo/tools" />);
  expect((await screen.findByRole("button", { name: "tools" })).getAttribute("aria-expanded")).toBe("false");
  expect(screen.queryByRole("heading", { name: "root.txt" })).toBeNull();
  second.rerender(<ProjectFilesPane project={project} scopeKey="session:a" cwd="/linked/repo/tools" />);
  expect((await screen.findByRole("region", { name: "预览内容" })).scrollTop).toBe(1450);
  expect((await screen.findByRole("button", { name: "tools" })).getAttribute("aria-expanded")).toBe("false");
});

it("requires a choice between roots and ignores a late lookup from a superseded request", async () => {
  let finish!: (data: Awaited<ReturnType<typeof api.locateProjectFile>>) => void;
  vi.mocked(api.locateProjectFile)
    .mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }))
    .mockResolvedValueOnce([{ rootId: "main", path: ["code.ts"] }, { rootId: "linked", path: ["code.ts"] }]);
  vi.mocked(api.readProjectFile).mockResolvedValue({ revision: "before", kind: "binary", text: null, size: 200, truncated: false });
  const { rerender } = render(<ProjectFilesPane project={project} scopeKey="session:1"
    request={{ sequence: 1, text: "stale.ts" }} />);
  await waitFor(() => expect(api.locateProjectFile).toHaveBeenCalledWith("p1", "stale.ts", null));
  rerender(<ProjectFilesPane project={project} scopeKey="session:1" cwd="/linked/repo"
    request={{ sequence: 2, text: "code.ts", cwd: "/main/repo" }} />);
  const pick = await screen.findByRole("button", { name: "/linked/repo/code.ts" });
  expect(api.readProjectFile).not.toHaveBeenCalled();
  fireEvent.click(pick);
  expect(await screen.findByText("二进制文件")).toBeTruthy();
  expect(api.readProjectFile).toHaveBeenCalledWith("p1", "linked", ["code.ts"]);
  await act(async () => finish([{ rootId: "main", path: ["stale.ts"] }]));
  expect(screen.queryByRole("heading", { name: "stale.ts" })).toBeNull();
  expect(screen.getByRole("heading", { name: "code.ts" })).toBeTruthy();

  expect(screen.queryByRole("textbox", { name: "项目文件位置" })).toBeNull();
  const openPath = screen.getByRole("button", { name: "打开路径" });
  fireEvent.click(openPath);
  const input = screen.getByRole("textbox", { name: "项目文件位置" });
  expect(document.activeElement).toBe(input);
  fireEvent.change(input, { target: { value: "absent.txt" } });
  fireEvent.click(screen.getByRole("button", { name: "打开" }));
  expect((await screen.findByRole("alert")).textContent).toContain("找不到此文件");
  expect(api.locateProjectFile).toHaveBeenLastCalledWith("p1", "absent.txt", "/linked/repo");
  fireEvent.keyDown(input, { key: "Escape" });
  expect(openPath.getAttribute("aria-expanded")).toBe("false");
  expect(document.activeElement).toBe(openPath);
});

it("moves through visible rows, skips locked entries and returns keyboard focus to the selected file", async () => {
  const name = "消息归档与工作区恢复的完整验证.integration.test.tsx";
  vi.mocked(api.listProjectFiles).mockImplementation(async (_project, _root, path) => ({
    entries: path.length ? [{ name, kind: "file" }] : [
      { name: "src", kind: "directory" }, { name: "locked", kind: "unavailable" }, { name: "notes", kind: "file" },
    ], next_cursor: null,
  }));
  vi.mocked(api.readProjectFile).mockResolvedValue(preview("one\ntwo\nthree"));
  render(<ProjectFilesPane project={project} scopeKey="session:keys" />);
  const tree = screen.getByRole("region", { name: "文件目录" });
  const button = (name: string) => within(tree).getByRole("button", { name });
  const key = (key: string) => fireEvent.keyDown(document.activeElement!, { key });
  await within(tree).findByRole("button", { name: "src" });
  act(() => tree.focus());
  expect(document.activeElement).toBe(button("/main/repo"));
  key("ArrowRight");
  expect(document.activeElement).toBe(button("src"));
  fireEvent.keyDown(button("src"), { key: "ArrowRight", altKey: true });
  expect(button("src").getAttribute("aria-expanded")).toBe("false");
  key("ArrowRight");
  const file = await within(tree).findByRole("button", { name });
  key("ArrowRight");
  expect(document.activeElement).toBe(file);
  key("ArrowLeft");
  expect(document.activeElement).toBe(button("src"));
  key("ArrowLeft");
  key("ArrowDown");
  expect(document.activeElement).toBe(button("notes"));
  key("End");
  expect(document.activeElement).toBe(button("/linked/repo"));
  key("Home");
  key("ArrowDown");
  key(" ");
  key("ArrowDown");
  expect(document.activeElement).toBe(file);
  fireEvent.keyDown(file, { key: "Enter", isComposing: true });
  expect(api.readProjectFile).not.toHaveBeenCalled();
  key("Enter");
  const content = await screen.findByRole("region", { name: "预览内容" });
  expect(api.readProjectFile).toHaveBeenCalledWith("p1", "main", ["src", name]);
  expect(screen.getByRole("heading", { name }).textContent).toBe(name);
  expect(file.title).toBe(name);
  expect(file.getAttribute("aria-current")).toBe("true");
  fireEvent.keyDown(content, { key: "g", metaKey: true });
  const input = screen.getByRole("textbox", { name: "行号或行列" });
  expect(document.activeElement).toBe(input);
  fireEvent.change(input, { target: { value: "2:2" } });
  fireEvent.click(screen.getByRole("button", { name: "跳转" }));
  expect(document.activeElement).toBe(content);
  expect(within(content).getByRole("button", { name: "第 2 行", current: "location" })).toBeTruthy();
  key("Backspace");
  expect(document.activeElement).toBe(file);
  expect(api.readProjectFile).toHaveBeenCalledTimes(1);
});

it("reveals a link under a collapsed directory past page one and restores a manually scrolled viewport", async () => {
  vi.mocked(api.listProjectFiles).mockImplementation(async (_p, _r, path, cursor) => {
    if (!path.length) return { entries: [{ name: "src", kind: "directory" }, { name: "a.txt", kind: "file" }], next_cursor: null };
    return cursor ? { entries: [{ name: "z.txt", kind: "file" }], next_cursor: "unneeded" }
      : { entries: [{ name: "b.txt", kind: "file" }], next_cursor: "page-two" };
  });
  vi.mocked(api.locateProjectFile).mockResolvedValue([{ rootId: "main", path: ["src", "z.txt"] }]);
  vi.mocked(api.readProjectFile).mockResolvedValue(preview("line\n".repeat(220)));
  const pane = (sequence?: number) => <ProjectFilesPane project={project} scopeKey="project:history"
    request={sequence ? { sequence, text: "src/z.txt:43:2" } : null} />;
  const { rerender } = render(pane());
  const folder = await screen.findByRole("button", { name: "src" });
  fireEvent.click(folder);
  await screen.findByRole("button", { name: "加载更多" });
  fireEvent.click(folder);
  fireEvent.click(screen.getByRole("button", { name: "a.txt" }));
  const content = await screen.findByRole("region", { name: "预览内容" });
  content.scrollTop = 1840;
  content.scrollLeft = 40;
  fireEvent.scroll(content);
  expect(api.listProjectFiles).toHaveBeenCalledTimes(2);
  rerender(pane(1));
  const selected = await screen.findByRole("button", { name: "z.txt", current: true });
  expect(folder.getAttribute("aria-expanded")).toBe("true");
  expect(api.listProjectFiles).toHaveBeenCalledTimes(3);
  expect(api.listProjectFiles).toHaveBeenLastCalledWith("p1", "main", ["src"], "page-two");
  fireEvent.click(screen.getByRole("button", { name: "收起文件目录" }));
  fireEvent.click(screen.getByRole("button", { name: "展开文件目录" }));
  expect(document.activeElement).toBe(selected);
  fireEvent.click(screen.getByRole("button", { name: "返回上一位置" }));
  const restored = await screen.findByRole("region", { name: "预览内容" });
  expect(restored.scrollTop).toBe(1840);
  expect(restored.scrollLeft).toBe(40);
  expect(document.activeElement).toBe(restored);
  expect(screen.getByRole("button", { name: "a.txt", current: true })).toBeTruthy();
});

it("keeps a pending path visible, cancels stale lookups and rejects results outside current roots", async () => {
  let finish!: (value: {rootId: string; path: string[]}[]) => void;
  vi.mocked(api.locateProjectFile).mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }))
    .mockResolvedValueOnce([{ rootId: "retired", path: ["secret.txt"] }]);
  const request = { sequence: 1, text: "a.ts" };
  const view = render(<ProjectFilesPane project={project} scopeKey="session:cancel" request={request} />);
  expect(screen.queryByText("正在定位文件…")).toBeNull();
  await screen.findByText("正在定位文件…");
  view.rerender(<ProjectFilesPane project={{ ...project, workspace_paths: [...project.workspace_paths] }}
    scopeKey="session:cancel" request={request} />);
  expect(api.locateProjectFile).toHaveBeenCalledTimes(1);
  fireEvent.click(screen.getByRole("button", { name: "取消" }));
  await act(async () => finish([{ rootId: "main", path: ["a.ts"] }]));
  expect(screen.queryByText("正在定位文件…")).toBeNull();
  expect(document.activeElement).toBe(screen.getByRole("button", { name: "打开路径" }));
  fireEvent.click(screen.getByRole("button", { name: "打开路径" }));
  fireEvent.click(screen.getByRole("button", { name: "打开" }));
  expect((await screen.findByRole("alert")).textContent).toContain("找不到此文件");
  expect(api.readProjectFile).not.toHaveBeenCalled();
});

it("preserves text, selection offsets and one cross-token search mark in a colored preview", async () => {
  const source = 'const path = "https://example.test/🌱"; // <script>text</script>';
  const long = "let counter = 42; " + "x".repeat(4096);
  vi.mocked(api.locateProjectFile).mockResolvedValue([{ rootId: "main", path: ["view.tsx"] }]);
  vi.mocked(api.readProjectFile).mockResolvedValue(preview(source + "\n\n" + long));
  render(<ProjectFilesPane project={project} scopeKey="session:syntax" request={{ sequence: 1, text: "view.tsx:1:3" }} />);
  const content = await screen.findByRole("region", { name: "预览内容" });
  const [first, empty, last] = content.querySelectorAll("code");
  expect(first.textContent).toBe(source);
  expect(first.querySelector("[data-file-column]")?.textContent).toBe("n");
  expect(first.querySelector('[data-syntax="string"]')?.textContent).toBe('"https://example.test/🌱"');
  expect(first.querySelector("script")).toBeNull();
  expect(empty.textContent).toBe("");
  expect(empty.querySelector("br")).toBeTruthy();
  expect(last.textContent).toBe(long);
  expect(last.querySelector("[data-syntax]")).toBeNull();
  fireEvent.keyDown(content, { key: "f", ctrlKey: true });
  const query = 'st path = "https';
  fireEvent.change(screen.getByRole("searchbox"), { target: { value: query } });
  expect(first.querySelectorAll("mark")).toHaveLength(1);
  expect(first.querySelector("mark[data-file-column]")?.textContent).toBe(query);
  expect(first.textContent).toBe(source);
  expect(screen.getByRole("button", { name: "跳到行" }).textContent).toBe("1:4");
  fireEvent.click(screen.getByRole("button", { name: "关闭查找" }));
  expect(first.querySelector("mark")).toBeNull();
  expect(first.textContent).toBe(source);
  fireEvent.click(screen.getByRole("button", { name: "第 2 行" }));
  expect(empty.querySelector("[data-file-column]")?.textContent).toBe("");
  expect(Array.from(content.querySelectorAll("code"), node => node.textContent).join("\n")).toBe(source + "\n\n" + long);
  expect(api.readProjectFile).toHaveBeenCalledTimes(1);
});

it("closes just the reader and reopens a recent file in its original root without reloading the tree", async () => {
  vi.mocked(api.listProjectFiles).mockResolvedValue({ entries: [{ name: "README.md", kind: "file" }], next_cursor: null });
  vi.mocked(api.readProjectFile).mockResolvedValue(preview("项目说明"));
  const pane = (scopeKey: string) => <ProjectFilesPane project={project} scopeKey={scopeKey} />;
  const view = render(pane("session:one"));
  const tree = screen.getByRole("region", { name: "文件目录" });
  fireEvent.click(await screen.findByRole("button", { name: "README.md" }));
  await screen.findByRole("region", { name: "预览内容" });
  fireEvent.click(screen.getByRole("button", { name: "关闭文件预览" }));
  expect(screen.queryByRole("region", { name: "预览内容" })).toBeNull();
  expect(screen.getByRole("region", { name: "文件目录" })).toBe(tree);
  const recent = within(screen.getByRole("group", { name: "最近打开" }));
  fireEvent.click(recent.getByRole("button", { name: "/main/repo/README.md" }));
  await screen.findByRole("region", { name: "预览内容" });
  expect(api.listProjectFiles).toHaveBeenCalledTimes(1);
  expect(api.readProjectFile).toHaveBeenCalledTimes(2);
  expect(api.readProjectFile).toHaveBeenLastCalledWith("p1", "main", ["README.md"]);
  view.rerender(pane("session:two"));
  await screen.findByRole("button", { name: "README.md" });
  expect(screen.queryByRole("group", { name: "最近打开" })).toBeNull();
  expect(screen.queryByRole("region", { name: "预览内容" })).toBeNull();
});
