import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { api } from "../../api";
import { useSessionContextMenu } from "./SessionRename";
import SessionCurrentItem from "./SessionCurrentItem";
import { LinkedEntry, type LinkedItem } from "../workspaces/LinkedItems";
import { notifyDataChanged } from "../../app/routes";

vi.mock("../../api", () => ({ api: { renameSession: vi.fn() } }));
vi.mock("../../app/routes", async importOriginal => ({
  ...await importOriginal<typeof import("../../app/routes")>(), notifyDataChanged: vi.fn(),
}));
afterEach(() => { cleanup(); vi.clearAllMocks(); });

function Row({ customTitle }: { customTitle?: string }) {
  const context = useSessionContextMenu("local", "当前名称", customTitle);
  return <><button ref={context.anchor as React.RefObject<HTMLButtonElement>} onContextMenu={context.onContextMenu}
    onKeyDown={context.onContextKey}>会话</button>{context.menu}</>;
}

it("renames a local session with trimmed text and refreshes the lists", async () => {
  vi.mocked(api.renameSession).mockResolvedValue(undefined);
  render(<Row />);
  fireEvent.contextMenu(screen.getByRole("button", { name: "会话" }));
  fireEvent.click(screen.getByRole("menuitem", { name: "重命名" }));
  const input = screen.getByRole("textbox", { name: "会话名称" });
  expect((input as HTMLInputElement).value).toBe("当前名称");
  fireEvent.change(input, { target: { value: "字".repeat(81) } });
  expect((screen.getByRole("button", { name: "保存" }) as HTMLButtonElement).disabled).toBe(true);
  fireEvent.change(input, { target: { value: "  新名称  " } });
  await act(async () => { fireEvent.click(screen.getByRole("button", { name: "保存" })); });
  expect(api.renameSession).toHaveBeenCalledWith("local", "新名称");
  expect(notifyDataChanged).toHaveBeenCalledWith(["sessions"]);
  expect(screen.queryByRole("dialog")).toBeNull();
});

it("restores the default from the keyboard menu and permits retry after failure", async () => {
  vi.mocked(api.renameSession).mockRejectedValueOnce(new Error("失败")).mockResolvedValueOnce(undefined);
  render(<Row customTitle="自定义" />);
  const row = screen.getByRole("button", { name: "会话" });
  fireEvent.keyDown(row, { key: "F10", shiftKey: true });
  await act(async () => { fireEvent.click(screen.getByRole("menuitem", { name: "恢复默认名称" })); });
  fireEvent.contextMenu(row);
  await act(async () => { fireEvent.click(screen.getByRole("menuitem", { name: "恢复默认名称" })); });
  await waitFor(() => expect(api.renameSession).toHaveBeenCalledTimes(2));
  expect(api.renameSession).toHaveBeenLastCalledWith("local", null);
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
  screen.getByText("远程事项");
  expect(screen.queryByRole("menuitem", { name: "重命名" })).toBeNull();
  rerender(<LinkedEntry item={{ ...item, remoteSession: { ...item.remoteSession!, current_item_title: null } }} mode={mode} navigate={vi.fn()} />);
  expect(screen.queryByText("远程事项")).toBeNull();
});
