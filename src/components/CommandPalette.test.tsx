import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import CommandPalette from "./CommandPalette";
import { api } from "../api";
import type { NavigationItem, NavigationResults } from "../types";
import type { Route } from "../app/routes";

vi.mock("../api", () => ({ api: { lookupNavigation: vi.fn(), searchHistoryMessages: vi.fn() } }));
beforeEach(() => {
  vi.mocked(api.lookupNavigation).mockReset().mockResolvedValue({ items: [], has_more: false });
  vi.mocked(api.searchHistoryMessages).mockReset();
});
afterEach(cleanup);

function item(over: Partial<NavigationItem> = {}): NavigationItem {
  return { kind: "agent_tool", ref_id: "codex", title: "Codex", hint: "运行工具详情", agent: "codex", archived: false, ...over };
}
const cases: { entry: NavigationItem; route: Route }[] = [
  { entry: item(), route: { view: "agent-tools", agent: "codex" } },
  { entry: item({ kind: "project", ref_id: "p", title: "Project", hint: "/repo", agent: null }), route: { view: "project", projectId: "p", initialTitle: "Project" } },
  { entry: item({ kind: "workstream", ref_id: "w", title: "Task", hint: "", agent: null, archived: true }), route: { view: "workstream", workstreamId: "w", initialTitle: "Task" } },
  { entry: item({ kind: "session", ref_id: "s", title: "Conversation", hint: "/repo" }), route: { view: "session", sessionId: "s", initialTitle: "Conversation", initialTool: "codex" } },
  { entry: item({ kind: "skill", ref_id: "review", title: "Review Skill", hint: "Code review helper", agent: null }), route: { view: "skill", resourceId: "review", initialTitle: "Review Skill" } },
  { entry: item({ kind: "agent", ref_id: "ap", title: "Mom", agent: null }), route: { view: "project", projectId: "ap", initialTitle: "Mom", entry: "agent", fromAgents: true } },
  { entry: item({ kind: "team", ref_id: "team", title: "Release Team", agent: null }), route: { view: "team", teamId: "team", initialTitle: "Release Team" } },
  { entry: item({ kind: "schedule_template", ref_id: "schedule", title: "Heartbeat", agent: null }), route: { view: "schedule-template", templateId: "schedule", initialTitle: "Heartbeat" } },
  { entry: item({ kind: "package", ref_id: "package", title: "Toolkit", agent: null }), route: { view: "package", packageId: "package", initialTitle: "Toolkit" } },
];
it("opens the appropriate detail for each kind in a mixed result list", async () => {
  vi.mocked(api.lookupNavigation).mockResolvedValue({ items: cases.map(({ entry }) => entry), has_more: false });
  const navigate = vi.fn();
  const onClose = vi.fn();
  render(<CommandPalette navigate={navigate} onClose={onClose} />);
  await screen.findByRole("option", { name: /Codex/ });
  expect(screen.getByText("已归档")).toBeTruthy();
  for (const { entry, route } of cases) {
    fireEvent.click(screen.getByRole("option", { name: new RegExp(entry.title) }));
    expect(navigate).toHaveBeenLastCalledWith(route);
  }
  expect(onClose).toHaveBeenCalledTimes(cases.length);
});

it("ignores obsolete object kinds while keeping current results keyboard-accessible", async () => {
  const removed = item({ kind: "obsolete" as NavigationItem["kind"], title: "旧收藏" });
  vi.mocked(api.lookupNavigation).mockResolvedValue({ items: [removed, item()], has_more: false });
  const navigate = vi.fn();
  render(<CommandPalette navigate={navigate} onClose={vi.fn()} />);
  await screen.findByRole("option", { name: /Codex/ });
  expect(screen.queryByText("旧收藏")).toBeNull();
  fireEvent.keyDown(screen.getByRole("combobox"), { key: "Enter" });
  expect(navigate).toHaveBeenCalledWith({ view: "agent-tools", agent: "codex" });
});

it("discards superseded lookup responses and never opens a stale result while typing", async () => {
  let resolveOld!: (value: NavigationResults) => void;
  vi.mocked(api.lookupNavigation).mockImplementation(query => query === "old"
    ? new Promise(resolve => { resolveOld = resolve; })
    : Promise.resolve({ items: [item({ title: query === "new" ? "New AgentTool" : "Recent AgentTool" })], has_more: false }));
  const navigate = vi.fn();
  render(<CommandPalette navigate={navigate} onClose={vi.fn()} />);
  await screen.findByRole("option", { name: /Recent AgentTool/ });
  const input = screen.getByRole("combobox");
  fireEvent.change(input, { target: { value: "old" } });
  fireEvent.keyDown(input, { key: "Enter" });
  expect(navigate).not.toHaveBeenCalled();
  await waitFor(() => expect(api.lookupNavigation).toHaveBeenCalledWith("old"));
  fireEvent.change(input, { target: { value: "new" } });
  await screen.findByRole("option", { name: /New AgentTool/ });
  await act(async () => { resolveOld({ items: [item({ title: "Old AgentTool" })], has_more: false }); });
  expect(screen.queryByText("Old AgentTool")).toBeNull();
  expect(screen.queryByText("Recent AgentTool")).toBeNull();
  fireEvent.keyDown(input, { key: "Enter" });
  expect(navigate).toHaveBeenCalledWith({ view: "agent-tools", agent: "codex" });
});

it("supports keyboard selection without treating IME confirmation as navigation", async () => {
  const project = cases[1].entry;
  vi.mocked(api.lookupNavigation).mockResolvedValue({ items: [item(), project], has_more: false });
  const navigate = vi.fn();
  const onClose = vi.fn();
  render(<CommandPalette navigate={navigate} onClose={onClose} />);
  await screen.findByRole("option", { name: /Project/ });
  const input = screen.getByRole("combobox");
  fireEvent.keyDown(input, { key: "Enter", keyCode: 229 });
  expect(navigate).not.toHaveBeenCalled();
  fireEvent.keyDown(input, { key: "Escape", keyCode: 229 });
  expect(onClose).not.toHaveBeenCalled();
  fireEvent.keyDown(input, { key: "ArrowDown" });
  fireEvent.keyDown(input, { key: "Enter" });
  expect(navigate).toHaveBeenCalledWith(cases[1].route);
});

it("allows retry after a failed lookup and explains bounded results", async () => {
  vi.mocked(api.lookupNavigation).mockRejectedValueOnce(new Error("unavailable"))
    .mockResolvedValue({ items: [item({ agent: "qoder", ref_id: "qoder", title: "Qoder" })], has_more: true });
  render(<CommandPalette navigate={vi.fn()} onClose={vi.fn()} />);
  await screen.findByRole("alert");
  fireEvent.click(screen.getByRole("button", { name: "重试" }));
  await screen.findByRole("option", { name: /Qoder/ });
  expect(screen.queryByRole("alert")).toBeNull();
  expect(screen.getByText(/补充名称或目录/)).toBeTruthy();
});

it("switches from object lookup to history and opens an exact message with its session identity", async () => {
  vi.mocked(api.lookupNavigation).mockResolvedValue({ items: [item()], has_more: false });
  const timestamp = "2026-11-20T12:00:00Z";
  vi.mocked(api.searchHistoryMessages).mockResolvedValue({
    items: [{ id: "message-42", session_id: "session-a", title: "部署复盘", timestamp, snippet: "已约定「迁移边界」，另见「验收标准」" }], has_more: false,
  });
  const navigate = vi.fn();
  render(<CommandPalette navigate={navigate} onClose={vi.fn()} />);
  await screen.findByRole("option", { name: /Codex/ });
  fireEvent.click(screen.getByRole("button", { name: "历史消息" }));
  expect(screen.queryByRole("option")).toBeNull();
  expect(api.searchHistoryMessages).not.toHaveBeenCalled();
  const input = screen.getByRole("combobox");
  expect(document.activeElement).toBe(input);
  fireEvent.change(input, { target: { value: "迁移边界" } });
  let hit = await screen.findByRole("option", { name: /部署复盘.*迁移边界/ });
  expect(hit.querySelector("time")?.dateTime).toBe(timestamp);
  expect(Array.from(hit.querySelectorAll("mark"), mark => mark.textContent)).toEqual(["「迁移边界」"]);
  expect(api.searchHistoryMessages).toHaveBeenCalledWith("迁移边界", undefined);
  fireEvent.click(screen.getByRole("button", { name: "清空搜索" }));
  expect((input as HTMLInputElement).value).toBe("");
  expect(document.activeElement).toBe(input);
  expect(screen.queryByRole("option")).toBeNull();
  fireEvent.change(input, { target: { value: "迁移边界" } });
  hit = await screen.findByRole("option", { name: /部署复盘.*迁移边界/ });
  fireEvent.click(hit);
  expect(navigate).toHaveBeenCalledWith({ view: "session", sessionId: "session-a", entry: "conversation",
    messageAnchor: { id: "message-42", requestId: expect.any(Number) }, initialTitle: "部署复盘" });
});
