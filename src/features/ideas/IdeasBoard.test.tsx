import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { api } from "../../api";
import { clearReadResources } from "../../hooks/readResource";
import { viewState } from "../../hooks/useViewState";
import type { Idea, ProjectCardData } from "../../types";
import IdeasBoard from "./IdeasBoard";
import IdeaDetailView from "./IdeaDetailView";
import { EVT_REMOVED, isRemovedRoute, removedTargets } from "../../app/removedTargets";

const navigate = vi.fn();

vi.mock("../../api", () => ({ api: {
  listIdeas: vi.fn(), listProjectCards: vi.fn(), saveIdea: vi.fn(), deleteIdea: vi.fn(),
} }));

const idea = (id: string, overrides: Partial<Idea> = {}): Idea => ({
  id, title: id, body: "", project_id: null, project_name: null, source_session_id: null, source_name: null,
  created_at: "2026-12-01T00:00:00Z", updated_at: "2026-12-01T00:00:00Z", revision: 1, ...overrides,
});
const project = { id: "p1", name: "项目甲", visibility: "normal", is_agent: false } as ProjectCardData;

beforeEach(() => {
  cleanup(); vi.resetAllMocks(); clearReadResources(); viewState.clear(); localStorage.clear();
  vi.mocked(api.listProjectCards).mockResolvedValue([project,
    { id: "agent", name: "智能体", visibility: "normal", is_agent: true } as ProjectCardData,
    { id: "noending-system", name: "系统", visibility: "normal", is_agent: false } as ProjectCardData]);
  vi.mocked(api.listIdeas).mockResolvedValue([]);
});
afterEach(() => { cleanup(); removedTargets.ideas.clear(); });

function board(creating = false, close = vi.fn()) {
  return render(<IdeasBoard navigate={navigate} header={count => <h1>资料库 {count}</h1>} creating={creating} onCloseCreate={close} />);
}

it("shows ideas newest first and filters by search and project in both board views", async () => {
  vi.mocked(api.listIdeas).mockResolvedValue([
    idea("旧想法", { project_id: "p1", project_name: "项目甲", body: "## 先看这里\n\nAlpha", updated_at: "2026-12-01T00:00:00Z" }),
    idea("新想法", { body: "Beta", source_session_id: "s1", source_name: "会话甲", updated_at: "2026-12-03T00:00:00Z" }),
  ]);
  board();
  const list = within(await screen.findByRole("region", { name: "想法列表" }));
  expect(list.getAllByRole("button", { name: /^(新想法|旧想法)$/ }).map(button => button.textContent)).toEqual(["新想法", "旧想法"]);
  expect(list.getByText(/会话甲/)).toBeTruthy();
  expect(list.queryByRole("button", { name: /删除/ })).toBeNull();
  fireEvent.click(list.getByText("Beta"));
  expect(navigate).toHaveBeenCalledWith({ view: "idea", ideaId: "新想法", initialTitle: "新想法" });
  expect(screen.queryByRole("dialog")).toBeNull();
  expect(list.getByText(/用户/)).toBeTruthy();
  expect(list.getByText("先看这里")).toBeTruthy();
  expect(list.queryByText(/Alpha/)).toBeNull();

  fireEvent.change(screen.getByRole("textbox", { name: "搜索想法" }), { target: { value: "Alpha" } });
  expect(list.queryByRole("button", { name: "新想法" })).toBeNull();
  expect(list.getByRole("button", { name: "旧想法" })).toBeTruthy();
  fireEvent.change(screen.getByRole("textbox", { name: "搜索想法" }), { target: { value: "" } });
  fireEvent.click(screen.getByRole("button", { name: "筛选" }));
  fireEvent.click(screen.getByRole("menuitemcheckbox", { name: "项目甲" }));
  expect(list.queryByRole("button", { name: "新想法" })).toBeNull();
  expect(list.getByRole("button", { name: "旧想法" })).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: "列表视图" }));
  expect(screen.getByRole("region", { name: "想法列表" }).className).toContain("board-list");
  fireEvent.click(screen.getByRole("button", { name: "旧想法" }));
  expect(navigate).toHaveBeenLastCalledWith({ view: "idea", ideaId: "旧想法", initialTitle: "旧想法" });
  vi.mocked(api.listIdeas).mockResolvedValue([idea("同步想法", { project_id: "p1", project_name: "项目甲" })]);
  await act(async () => { window.dispatchEvent(new Event("noending:sync")); });
  expect(await screen.findByRole("button", { name: "同步想法" })).toBeTruthy();
});

it("creates a project idea, previews Markdown without loading remote images, and validates size limits", async () => {
  const close = vi.fn();
  const saved = idea("new", { title: "新想法", project_id: "p1", project_name: "项目甲" });
  vi.mocked(api.listIdeas).mockResolvedValueOnce([]).mockResolvedValue([saved]);
  vi.mocked(api.saveIdea).mockResolvedValue(saved);
  board(true, close);
  const dialog = within(screen.getByRole("dialog", { name: "新建想法" }));
  fireEvent.change(dialog.getByRole("textbox", { name: "标题" }), { target: { value: "新想法" } });
  fireEvent.change(dialog.getByRole("textbox", { name: "正文（Markdown，可留空）" }), {
    target: { value: "![remote](https://example.com/image.png)" },
  });
  fireEvent.click(dialog.getByRole("button", { name: "预览" }));
  expect(dialog.queryByRole("img")).toBeNull();
  expect(dialog.getByText("图片：remote")).toBeTruthy();
  expect(dialog.queryByRole("textbox", { name: "正文（Markdown，可留空）" })).toBeNull();
  fireEvent.click(dialog.getByRole("button", { name: "编辑" }));
  expect(dialog.getByRole("textbox", { name: "正文（Markdown，可留空）" })).toHaveProperty("value", "![remote](https://example.com/image.png)");
  fireEvent.click(dialog.getByRole("button", { name: "项目：无项目" }));
  fireEvent.click(await screen.findByRole("option", { name: "项目甲" }));
  fireEvent.click(dialog.getByRole("button", { name: "项目：项目甲" }));
  expect(screen.queryByRole("option", { name: "智能体" })).toBeNull();
  expect(screen.queryByRole("option", { name: "系统" })).toBeNull();
  fireEvent.click(dialog.getByRole("button", { name: "项目：项目甲" }));
  fireEvent.change(dialog.getByRole("textbox", { name: "标题" }), { target: { value: "字".repeat(201) } });
  expect(dialog.getByRole("button", { name: "保存" })).toHaveProperty("disabled", true);
  expect(dialog.getByText("标题最多 200 字符。")).toBeTruthy();
  fireEvent.change(dialog.getByRole("textbox", { name: "标题" }), { target: { value: "新想法" } });
  fireEvent.change(dialog.getByRole("textbox", { name: "正文（Markdown，可留空）" }), { target: { value: "汉".repeat(22000) } });
  expect(dialog.getByRole("button", { name: "保存" })).toHaveProperty("disabled", true);
  expect(dialog.getByText("正文最多 64 KiB。")).toBeTruthy();
  fireEvent.change(dialog.getByRole("textbox", { name: "正文（Markdown，可留空）" }), { target: { value: "正文" } });
  fireEvent.click(dialog.getByRole("button", { name: "保存" }));
  await waitFor(() => expect(api.saveIdea).toHaveBeenCalledWith({ title: "新想法", body: "正文", project_id: "p1" }));
  await waitFor(() => expect(close).toHaveBeenCalled());
  expect(navigate).toHaveBeenCalledWith({ view: "idea", ideaId: "new", initialTitle: "新想法" });
});

it("keeps a stale edit from overwriting newer content and deletes with its revision", async () => {
  const first = idea("draft", { title: "原想法", body: "旧正文", revision: 3 });
  vi.mocked(api.listIdeas).mockResolvedValue([first]);
  vi.mocked(api.saveIdea).mockRejectedValueOnce("想法已更新或删除，请重新读取后再操作。");
  render(<IdeaDetailView ideaId={first.id} navigate={navigate} />);
  fireEvent.click(await screen.findByRole("button", { name: "编辑想法" }));
  const edit = within(screen.getByRole("dialog", { name: "编辑想法" }));
  fireEvent.change(edit.getByRole("textbox", { name: "正文（Markdown，可留空）" }), { target: { value: "我的草稿" } });
  fireEvent.click(edit.getByRole("button", { name: "保存" }));
  expect(await edit.findByText(/想法已被其他会话修改或删除/)).toBeTruthy();
  expect(edit.getByRole("textbox", { name: "正文（Markdown，可留空）" })).toHaveProperty("value", "我的草稿");
  expect(edit.getByRole("button", { name: "保存" })).toHaveProperty("disabled", true);
  expect(api.saveIdea).toHaveBeenCalledWith({ id: "draft", revision: 3, title: "原想法", body: "我的草稿", project_id: null });
  fireEvent.click(edit.getByRole("button", { name: "取消" }));

  const removed = vi.fn();
  window.addEventListener(EVT_REMOVED, removed, { once: true });
  fireEvent.click(screen.getByRole("button", { name: "删除想法" }));
  const confirm = within(screen.getByRole("dialog", { name: "删除想法" }));
  vi.mocked(api.deleteIdea).mockResolvedValue();
  vi.mocked(api.listIdeas).mockResolvedValue([]);
  fireEvent.click(confirm.getByRole("button", { name: "确认删除" }));
  await waitFor(() => expect(api.deleteIdea).toHaveBeenCalledWith("draft", 3));
  expect(await screen.findByText("此想法已移除")).toBeTruthy();
  expect(isRemovedRoute({ view: "idea", ideaId: first.id })).toBe(true);
  expect(removed.mock.calls[0][0].detail.replacement).toEqual({ view: "templates", tab: "ideas" });
});

it("reads full Markdown, opens linked objects and refreshes the title after editing", async () => {
  const note = idea("a", { title: "拓展看板", project_id: "p1", project_name: "项目甲",
    source_session_id: "session-12345", source_name: "Mora", body: "## 方案\n\n- 先验证\n\n![example](https://example.org/test)" });
  vi.mocked(api.listIdeas).mockResolvedValue([note]);
  render(<IdeaDetailView ideaId="a" navigate={navigate} />);
  expect(await screen.findByRole("heading", { name: "方案" })).toBeTruthy();
  expect(screen.queryByRole("dialog")).toBeNull();
  expect(screen.queryByRole("img")).toBeNull();
  expect(screen.getByText("图片：example")).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: "项目甲" }));
  expect(navigate).toHaveBeenCalledWith({ view: "project", projectId: "p1", initialTitle: "项目甲" });
  fireEvent.click(screen.getByRole("button", { name: /Mora/ }));
  expect(navigate).toHaveBeenLastCalledWith({ view: "session", sessionId: "session-12345" });
  expect(api.listProjectCards).not.toHaveBeenCalled();
  fireEvent.click(screen.getByRole("button", { name: "编辑想法" }));
  const dialog = within(screen.getByRole("dialog", { name: "编辑想法" }));
  vi.mocked(api.saveIdea).mockResolvedValue({ ...note, title: "新标题", revision: 2 });
  fireEvent.change(dialog.getByRole("textbox", { name: "标题" }), { target: { value: "新标题" } });
  fireEvent.click(dialog.getByRole("button", { name: "保存" }));
  expect(await screen.findByRole("heading", { name: "新标题" })).toBeTruthy();
  expect(screen.queryByRole("dialog")).toBeNull();
});

it("keeps the original ID without linking to a removed source session", async () => {
  vi.mocked(api.listIdeas).mockResolvedValue([idea("a", { source_session_id: "deleted-session", source_missing: true })]);
  render(<IdeaDetailView ideaId="a" navigate={navigate} />);
  expect(await screen.findByText("会话已移除")).toBeTruthy();
  expect(screen.getByText("暂无正文")).toBeTruthy();
  expect(screen.queryByRole("button", { name: /会话已移除/ })).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "标识信息" }));
  expect(screen.getByText("deleted-session")).toBeTruthy();
  expect(screen.getByRole("button", { name: "复制想法 ID" })).toBeTruthy();
});
