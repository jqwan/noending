import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { api } from "../../api";
import SessionCards from "./SessionTable";
import { session } from "./sessionFixtures";
import { deferred } from "../../test/deferred";
import { clearReadResources } from "../../hooks/readResource";
import { viewState } from "../../hooks/useViewState";
import SessionCurrentItem from "./SessionCurrentItem";
import { LinkedEntry, type LinkedItem } from "../workspaces/LinkedItems";
import { notifyDataChanged } from "../../app/routes";

vi.mock("../../api", () => ({ api: {
  renameSession: vi.fn(), getToolStatus: vi.fn().mockResolvedValue({}),
  getSessionTerminalStates: vi.fn().mockResolvedValue({}),
} }));
vi.mock("../../app/routes", async importOriginal => ({
  ...await importOriginal<typeof import("../../app/routes")>(), notifyDataChanged: vi.fn(),
}));
afterEach(() => { cleanup(); clearReadResources(); viewState.clear(); vi.clearAllMocks(); });

function table(mode: "cards" | "list", canRename?: boolean) {
  const row = session("local", { title: "当前名称" });
  return <SessionCards viewMode={mode} sessions={[canRename === undefined ? row : { ...row, can_rename: canRename }]}
    terminals={[]} projectNameById={new Map()} onOpen={vi.fn()} onResume={vi.fn()} onArchive={vi.fn()} />;
}

it.each(["cards", "list"] as const)("only opens the %s rename menu when native rename is available", async mode => {
  const { rerender } = await act(async () => render(table(mode)));
  const row = () => screen.getByText("当前名称");
  fireEvent.contextMenu(row());
  expect(screen.queryByRole("menu")).toBeNull();
  rerender(table(mode, false));
  fireEvent.keyDown(row(), { key: "F10", shiftKey: true });
  expect(screen.queryByRole("menu")).toBeNull();
  rerender(table(mode, true));
  fireEvent.contextMenu(row());
  expect(screen.getByRole("menuitem", { name: "重命名" })).toBeTruthy();
  rerender(table(mode, false));
  expect(screen.queryByRole("menu")).toBeNull();
});

it("keeps the draft on native failure and refreshes only after a successful retry", async () => {
  const pending = deferred<void>();
  vi.mocked(api.renameSession).mockReturnValueOnce(pending.promise).mockResolvedValueOnce(undefined);
  render(table("list", true));
  fireEvent.keyDown(screen.getByText("当前名称"), { key: "F10", shiftKey: true });
  fireEvent.click(screen.getByRole("menuitem", { name: "重命名" }));
  const input = screen.getByRole("textbox", { name: "会话名称" });
  const save = screen.getByRole("button", { name: "保存" });
  expect(input).toHaveProperty("value", "当前名称");
  for (const value of ["   ", "字".repeat(81)]) {
    fireEvent.change(input, { target: { value } });
    expect(save).toHaveProperty("disabled", true);
  }
  fireEvent.change(input, { target: { value: "  新名称  " } });
  fireEvent.click(save);
  expect(api.renameSession).toHaveBeenCalledWith("local", "新名称");
  expect(save).toHaveProperty("disabled", true);
  expect(notifyDataChanged).not.toHaveBeenCalled();
  await act(async () => pending.reject(new Error("原生文件不可写")));
  expect(screen.getByRole("alert").textContent).toContain("原生文件不可写");
  expect(input).toHaveProperty("value", "  新名称  ");
  expect(notifyDataChanged).not.toHaveBeenCalled();
  await act(async () => { fireEvent.click(save); });
  expect(notifyDataChanged).toHaveBeenCalledWith(["sessions"]);
  expect(screen.queryByRole("dialog")).toBeNull();
});

it("updates the subtitle as the current item changes or disappears", () => {
  const { rerender } = render(<SessionCurrentItem title="  第一项  " />);
  screen.getByText("第一项");
  rerender(<SessionCurrentItem title="第二项" />);
  expect(screen.queryByText("第一项")).toBeNull();
  screen.getByText("第二项");
  rerender(<SessionCurrentItem title={null} />);
  expect(screen.queryByText("第二项")).toBeNull();
});

it.each(["cards", "list"] as const)("shows the remote current item in %s without local rename", mode => {
  const item = {
    title: "远程会话", name: "设备", ref_id: "remote", kind: "session", agent: "codex",
    route: { view: "linked", origin: "https://example.test", target: { kind: "session", id: "s" } },
    remoteSession: { id: "s", title: "远程会话", agent: "codex", current_item_title: "远程事项" },
  } as LinkedItem;
  const { rerender } = render(<LinkedEntry item={item} mode={mode} navigate={vi.fn()} />);
  fireEvent.contextMenu(screen.getByText("远程事项"));
  expect(screen.queryByRole("menuitem", { name: "重命名" })).toBeNull();
  rerender(<LinkedEntry item={{ ...item, remoteSession: { ...item.remoteSession!, current_item_title: null } }} mode={mode} navigate={vi.fn()} />);
  expect(screen.queryByText("远程事项")).toBeNull();
});
