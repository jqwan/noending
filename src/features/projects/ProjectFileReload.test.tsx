import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { api } from "../../api";
import { viewState } from "../../hooks/useViewState";
import type { ProjectFilePreview, ProjectFileRoots } from "../../types";
import { ProjectFilesPane } from "./ProjectFilesPane";

vi.mock("../../api", () => ({
  api: {
    listProjectFiles: vi.fn(),
    locateProjectFile: vi.fn(),
    readProjectFile: vi.fn(),
    getProjectFileRevision: vi.fn(),
  },
}));

const project: ProjectFileRoots = {
  project: { id: "project", name: "示例", git_id: null, name_customized: false, visibility: "normal", created_at: "", updated_at: "" },
  workspace_paths: [{
    id: "root", project_id: "project", canonical_path: "/work/repo", exists: true, git_kind: "main", git_state: "detected",
  }],
};

function text(revision: string, value: string): ProjectFilePreview {
  return { revision, kind: "text", text: value, size: value.length, truncated: false };
}

function deferred<T>() {
  let finish!: (value: T) => void;
  let reject!: (reason: Error) => void;
  const promise = new Promise<T>((resolve, fail) => { finish = resolve; reject = fail; });
  return { promise, finish, reject };
}

async function advance(ms: number) {
  await act(async () => { vi.advanceTimersByTime(ms); });
}

async function focus() {
  await act(async () => { window.dispatchEvent(new Event("focus")); });
}

async function changeVisibility() {
  await act(async () => { document.dispatchEvent(new Event("visibilitychange")); });
}

async function press(control: HTMLElement) {
  await act(async () => { fireEvent.click(control); });
}

async function open(name: string) {
  const tree = within(screen.getByRole("region", { name: "文件目录" }));
  await press(await tree.findByRole("button", { name }));
}

function shown(value: string) {
  return waitFor(() => {
    const content = screen.getByRole("region", { name: "预览内容" });
    expect(content.textContent).toContain(value);
    return content;
  });
}

let documentHidden: boolean;

beforeEach(() => {
  viewState.clear();
  vi.useFakeTimers({ toFake: ["setInterval", "clearInterval"] });
  documentHidden = false;
  vi.spyOn(document, "hidden", "get").mockImplementation(() => documentHidden);
  vi.mocked(api.listProjectFiles).mockReset().mockResolvedValue({
    entries: [{ name: "a.txt", kind: "file" }, { name: "b.txt", kind: "file" }], next_cursor: null,
  });
  vi.mocked(api.locateProjectFile).mockReset().mockResolvedValue([{ rootId: "root", path: ["a.txt"] }]);
  vi.mocked(api.readProjectFile).mockReset().mockResolvedValue(text("before", "初次读取"));
  vi.mocked(api.getProjectFileRevision).mockReset().mockResolvedValue("before");
});
afterEach(() => {
  cleanup();
  vi.useRealTimers();
  vi.restoreAllMocks();
});

it("polls metadata every five seconds and reloads the body by hand at the same reading position", async () => {
  const version = (value: string) => Array.from({ length: 170 }, (_, i) => i === 99 ? value : `Line ${i + 1}`).join("\n");
  vi.mocked(api.readProjectFile).mockResolvedValueOnce(text("before", version("原预览第100行")));
  vi.mocked(api.getProjectFileRevision).mockResolvedValueOnce("before").mockResolvedValue("after");
  render(<ProjectFilesPane project={project} scopeKey="session:reader" request={{ sequence: 1, text: "a.txt:100:2" }} />);
  const content = await shown("原预览第100行");
  expect(within(content).getByRole("button", { name: "第 100 行", current: "location" })).toBeTruthy();
  expect(content.scrollTop).toBeGreaterThan(1000);
  content.scrollTop += 75;
  content.scrollLeft = 15;
  fireEvent.scroll(content);
  const scroll = content.scrollTop;

  await advance(4999);
  expect(api.getProjectFileRevision).not.toHaveBeenCalled();
  await advance(1);
  expect(api.getProjectFileRevision).toHaveBeenCalledWith("project", "root", ["a.txt"]);
  expect(screen.queryByRole("button", { name: "重新载入" })).toBeNull();
  await advance(5000);
  expect(screen.getByText("磁盘上的文件已更改。")).toBeTruthy();
  expect(content.textContent).toContain("原预览第100行");
  expect(api.readProjectFile).toHaveBeenCalledTimes(1);

  const body = deferred<ProjectFilePreview>();
  vi.mocked(api.readProjectFile).mockReturnValueOnce(body.promise);
  const reload = screen.getByRole("button", { name: "重新载入" });
  reload.focus();
  await press(reload);
  expect(document.activeElement).toBe(reload);
  expect(reload.getAttribute("aria-disabled")).toBe("true");
  expect(api.readProjectFile).toHaveBeenLastCalledWith("project", "root", ["a.txt"]);
  expect(api.readProjectFile).toHaveBeenCalledTimes(2);
  expect(content.textContent).toContain("原预览第100行");
  await act(async () => { body.finish(text("after", version("新预览第100行"))); });
  const updated = screen.getByRole("region", { name: "预览内容" });
  expect(updated.textContent).toContain("新预览第100行");
  expect(updated.textContent).not.toContain("原预览第100行");
  expect(within(updated).getByRole("button", { name: "第 100 行", current: "location" })).toBeTruthy();
  expect(updated.scrollTop).toBe(scroll);
  expect(updated.scrollLeft).toBe(15);
  expect(document.activeElement).toBe(updated);
  expect(screen.queryByRole("button", { name: "重新载入" })).toBeNull();
  await focus();
  expect(screen.queryByText("磁盘上的文件已更改。")).toBeNull();
  expect(api.readProjectFile).toHaveBeenCalledTimes(2);
});

it("checks on window focus and visibility return, and pauses while the document or panel is hidden", async () => {
  const pane = (hidden = false) => <div hidden={hidden}><ProjectFilesPane project={project} scopeKey="project:visible" /></div>;
  const view = render(pane());
  await open("a.txt");
  await shown("初次读取");
  await focus();
  expect(api.getProjectFileRevision).toHaveBeenCalledTimes(1);

  documentHidden = true;
  await changeVisibility();
  await advance(10_000);
  await focus();
  expect(api.getProjectFileRevision).toHaveBeenCalledTimes(1);

  documentHidden = false;
  await changeVisibility();
  expect(api.getProjectFileRevision).toHaveBeenCalledTimes(2);

  view.rerender(pane(true));
  await focus();
  await advance(5000);
  expect(api.getProjectFileRevision).toHaveBeenCalledTimes(2);
  view.rerender(pane());
  await focus();
  expect(api.getProjectFileRevision).toHaveBeenCalledTimes(3);

  // Simulate how a narrow sidebar's container query hides its mounted reader.
  const reader = screen.getByRole("region", { name: "预览内容" }).closest<HTMLElement>(".project-files-reader")!;
  const layout = reader.closest<HTMLElement>("[data-reading]")!;
  Object.defineProperty(reader, "checkVisibility", { value: () => layout.dataset.reading === "true" });
  await press(within(reader).getByRole("button", { name: "返回目录", hidden: true }));
  expect(layout.dataset.reading).toBe("false");
  await focus();
  await advance(5000);
  expect(api.getProjectFileRevision).toHaveBeenCalledTimes(3);
  await open("a.txt");
  expect(layout.dataset.reading).toBe("true");
  await focus();
  expect(api.getProjectFileRevision).toHaveBeenCalledTimes(4);
  expect(api.readProjectFile).toHaveBeenCalledTimes(1);

  view.unmount();
  await focus();
  await advance(5000);
  expect(api.getProjectFileRevision).toHaveBeenCalledTimes(4);
});

it("hides a vanished or restricted file until the user reloads its available version", async () => {
  const version = (value: string) => Array.from({ length: 170 }, (_, i) => i === 89 ? value : `Line ${i + 1}`).join("\n");
  vi.mocked(api.readProjectFile).mockResolvedValueOnce(text("before", version("撤销前第90行")));
  render(<ProjectFilesPane project={project} scopeKey="project:permissions" request={{ sequence: 1, text: "a.txt:90:9" }} />);
  const content = await shown("撤销前第90行");
  expect(within(content).getByRole("button", { name: "第 90 行", current: "location" })).toBeTruthy();
  content.scrollTop += 50;
  content.scrollLeft = 12;
  fireEvent.scroll(content);
  const scroll = content.scrollTop;

  vi.mocked(api.getProjectFileRevision)
    .mockRejectedValueOnce(Error("文件已不存在"))
    .mockRejectedValueOnce(Error("此路径已不在项目范围内"))
    .mockResolvedValueOnce("before");
  await focus();
  expect(screen.getByRole("alert").textContent).toContain("文件已不存在");
  expect(screen.queryByRole("region", { name: "预览内容" })).toBeNull();
  await focus();
  expect(screen.getByRole("alert").textContent).toContain("此路径已不在项目范围内");
  expect(screen.queryByRole("region", { name: "预览内容" })).toBeNull();

  await focus();
  expect(screen.queryByRole("alert")).toBeNull();
  expect(screen.getByText("文件已可读取。")).toBeTruthy();
  expect(screen.queryByRole("region", { name: "预览内容" })).toBeNull();
  expect(api.readProjectFile).toHaveBeenCalledTimes(1);
  vi.mocked(api.readProjectFile).mockResolvedValueOnce(text("after", version("恢复后的第90行")));
  await press(screen.getByRole("button", { name: "重新载入" }));
  const restored = await shown("恢复后的第90行");
  expect(within(restored).getByRole("button", { name: "第 90 行", current: "location" })).toBeTruthy();
  expect(restored.scrollTop).toBe(scroll);
  expect(restored.scrollLeft).toBe(12);
  expect(api.readProjectFile).toHaveBeenCalledTimes(2);

  vi.mocked(api.getProjectFileRevision).mockResolvedValueOnce("shorter");
  await focus();
  vi.mocked(api.readProjectFile).mockResolvedValueOnce(text("shorter", "一\n二\n终点"));
  await press(screen.getByRole("button", { name: "重新载入" }));
  const shortened = await shown("终点");
  expect(within(shortened).getByRole("button", { name: "第 3 行", current: "location" })).toBeTruthy();
  expect(screen.getByRole("button", { name: "跳到行" }).textContent).toBe("3:3");
  expect(screen.queryByText(/超出当前预览/)).toBeNull();
});

it("keeps an initial failure on the retry path and reads only when retry is selected", async () => {
  vi.mocked(api.readProjectFile).mockRejectedValueOnce(Error("初次读取失败"));
  render(<ProjectFilesPane project={project} scopeKey="project:initial-failure" />);
  await open("a.txt");
  const alert = await screen.findByRole("alert");
  expect(alert.textContent).toContain("初次读取失败");
  expect(screen.queryByRole("region", { name: "预览内容" })).toBeNull();
  expect(screen.queryByRole("button", { name: "重新载入" })).toBeNull();
  expect(within(alert).getByRole("button", { name: "重试" })).toBeTruthy();

  await focus();
  expect(api.getProjectFileRevision).toHaveBeenCalledWith("project", "root", ["a.txt"]);
  expect(api.readProjectFile).toHaveBeenCalledTimes(1);
  expect(screen.queryByRole("button", { name: "重新载入" })).toBeNull();

  await press(screen.getByRole("button", { name: "重试" }));
  await shown("初次读取");
  expect(api.readProjectFile).toHaveBeenCalledTimes(2);
});

it("drops late metadata and reload responses after switching files", async () => {
  vi.mocked(api.readProjectFile).mockImplementation(async (_projectId, _rootId, path) =>
    path[0] === "a.txt" ? text("before", "文件甲正文") : text("b", "文件乙正文"));
  const check = deferred<string>();
  vi.mocked(api.getProjectFileRevision).mockReturnValueOnce(check.promise).mockResolvedValue("b");
  render(<ProjectFilesPane project={project} scopeKey="project:switching" />);
  await open("a.txt");
  await shown("文件甲正文");
  await focus();
  expect(api.getProjectFileRevision).toHaveBeenLastCalledWith("project", "root", ["a.txt"]);

  await open("b.txt");
  await shown("文件乙正文");
  await act(async () => { check.reject(Error("旧文件不再可读")); });
  expect(screen.queryByText(/旧文件不再可读/)).toBeNull();
  await shown("文件乙正文");
  await focus();
  expect(api.getProjectFileRevision).toHaveBeenLastCalledWith("project", "root", ["b.txt"]);

  await open("a.txt");
  await shown("文件甲正文");
  vi.mocked(api.getProjectFileRevision).mockResolvedValueOnce("after");
  await focus();
  const reload = deferred<ProjectFilePreview>();
  vi.mocked(api.readProjectFile).mockReturnValueOnce(reload.promise);
  await press(screen.getByRole("button", { name: "重新载入" }));
  expect(api.readProjectFile).toHaveBeenLastCalledWith("project", "root", ["a.txt"]);

  await open("b.txt");
  await shown("文件乙正文");
  await act(async () => { reload.finish(text("after", "迟到的甲正文")); });
  const updated = await shown("文件乙正文");
  expect(updated.textContent).not.toContain("迟到的甲正文");
  expect(screen.queryByRole("button", { name: "重新载入" })).toBeNull();
});

it("ignores an older metadata error after manual reload and does not steal focus from another control", async () => {
  render(<ProjectFilesPane project={project} scopeKey="project:reload-race" />);
  await open("a.txt");
  await shown("初次读取");
  const old = deferred<string>();
  vi.mocked(api.getProjectFileRevision).mockResolvedValueOnce("after").mockReturnValueOnce(old.promise);
  await focus();
  await focus();
  expect(api.getProjectFileRevision).toHaveBeenCalledTimes(2);
  const body = deferred<ProjectFilePreview>();
  vi.mocked(api.readProjectFile).mockReturnValueOnce(body.promise);
  const reload = screen.getByRole("button", { name: "重新载入" });
  reload.focus();
  await press(reload);
  expect(document.activeElement).toBe(reload);
  const find = screen.getByRole("button", { name: "查找" });
  find.focus();
  await act(async () => { body.finish(text("after", "最新预览")); });
  expect(document.activeElement).toBe(find);
  await act(async () => { old.reject(Error("旧的读取限制")); });
  expect(screen.queryByText(/旧的读取限制/)).toBeNull();
  await shown("最新预览");
});
