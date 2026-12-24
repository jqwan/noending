import { LinkedEntry, type LinkedItem } from "../workspaces/LinkedItems";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import WorkstreamCard from "./WorkstreamCard";
import type { WorkstreamCardData } from "../../types";
afterEach(cleanup);
const card = { id: "w1", projects: [{ id: "p1", name: "主项目" }], description: "", created_at: "", updated_at: "",  last_activity_at: null,  title: "优化看板", visibility: "normal" } as WorkstreamCardData;
it("archives without navigating, and offers unarchive/delete only on archived cards", () => {
  const navigate = vi.fn(); const archive = vi.fn(); const restore = vi.fn(); const remove = vi.fn();
  const props = { mode: "full" as const, navigate, onArchive: archive, onRestore: restore, onDelete: remove };
  const { rerender } = render(<WorkstreamCard card={card} {...props} />);
  fireEvent.click(screen.getByRole("button", { name: "归档优化看板" }));
  expect(archive).toHaveBeenCalledWith(card);
  expect(navigate).not.toHaveBeenCalled();
  expect(screen.queryByRole("button", { name: /永久删除/ })).toBeNull();
  const archived = { ...card, visibility: "archived" as const };
  rerender(<WorkstreamCard card={archived} {...props} />);
  fireEvent.click(screen.getByRole("button", { name: "取消归档优化看板" }));
  fireEvent.click(screen.getByRole("button", { name: "永久删除优化看板" }));
  expect(restore).toHaveBeenCalledWith(archived);
  expect(remove).toHaveBeenCalledWith(archived);
  expect(navigate).not.toHaveBeenCalled();
});

it.each(["full", "list"] as const)("opens a long title once and keeps its deadline and action separate in %s mode", mode => {
  const title = "长标题".repeat(60);
  const task = { ...card, title, due_at: "2026-12-25", updated_at: "2026-12-21T12:00:00Z" };
  const navigate = vi.fn();
  const archive = vi.fn();
  render(<WorkstreamCard card={task} mode={mode} navigate={navigate} onArchive={archive} />);
  screen.getByText("2026-12-25 截止");
  screen.getByTitle(task.updated_at);
  fireEvent.click(screen.getByTitle(title));
  expect(navigate.mock.calls).toEqual([[{ view: "workstream", workstreamId: task.id, initialTitle: title }]]);
  fireEvent.click(screen.getByRole("button", { name: "归档" + title }));
  expect(archive).toHaveBeenCalledWith(task);
  expect(navigate).toHaveBeenCalledTimes(1);
});

it("displays task overview and project count without individual project names", () => {
  const cardData = {
    ...card,
    description: "这是任务描述内容",
    projects: [
      { id: "p1", name: "前端项目" },
      { id: "p2", name: "后端服务" },
    ],
  };
  render(<WorkstreamCard card={cardData} mode="full" navigate={vi.fn()} />);
  expect(screen.getByText("这是任务描述内容")).toBeTruthy();
  expect(screen.getByText("2 个项目")).toBeTruthy();
  expect(screen.queryByText("前端项目")).toBeNull();
  expect(screen.queryByText("后端服务")).toBeNull();
});

it("keeps linked task alerts, progress and source visible without local management actions", () => {
  const navigate = vi.fn();
  const item: LinkedItem = {
    ref_id: "remote", name: "设备甲", title: "远程验证", kind: "workstream", agent: null, archived: false, hint: "",
    route: { view: "linked", origin: "https://example.test", target: { kind: "task", id: "t" } },
    task: { id: "t", title: "远程验证", description: "检查同步", project_ids: ["p1"],
      counts: { total: 5, cancelled: 1, completed: 2, blocked: 1, review: 1 } },
  };
  const ui = render(<LinkedEntry mode="cards" item={item} navigate={navigate} />);
  expect(screen.getByTitle("受阻、待验收").textContent).toBe("受阻 +1");
  expect(screen.getByRole("img", { name: /来自 设备甲/ })).toBeTruthy();
  expect(screen.getByRole("progressbar")).toMatchObject({ value: 2, max: 4 });
  expect(screen.queryByRole("button", { name: /归档/ })).toBeNull();
  fireEvent.click(screen.getByText("远程验证"));
  ui.rerender(<LinkedEntry mode="list" item={item} navigate={navigate} />);
  fireEvent.click(screen.getByRole("button", { name: /远程验证.*受阻.*待验收/ }));
  expect(navigate.mock.calls).toEqual([[item.route], [item.route]]);
  expect(screen.queryByRole("button", { name: /归档/ })).toBeNull();
});

it.each(["full", "list", "compact"] as const)("marks an agent-only project with its own name in %s mode", mode => {
  render(<WorkstreamCard card={{ ...card, projects: [{id:"agent-p", name:"Mora", is_agent:true}] }} mode={mode} navigate={vi.fn()} />);
  expect(screen.getByTitle("智能体项目 · Mora").textContent).toBe("Mora");
  expect(screen.queryByText("1 个项目")).toBeNull();
});
