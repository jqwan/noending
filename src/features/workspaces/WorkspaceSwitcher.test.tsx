import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import WorkspaceSwitcher from "./WorkspaceSwitcher";

afterEach(cleanup);

function setup(compact = false) {
  const callbacks = {
    onSelect: vi.fn(), onRefresh: vi.fn(),
    onAdd: vi.fn(),
    onForget: vi.fn(async (_id: string) => {}),
  };
  const { container } = render(<WorkspaceSwitcher {...callbacks} compact={compact} activeId="second"
    hosts={["https://mac.home.ts.net"]}
    workspaces={[
      { id: "local", name: "笔记本", origin: "", state: "online" },
      { id: "first", name: "办公室", origin: "https://one.ts.net", state: "offline" },
      { id: "second", name: "办公室", origin: "https://two.ts.net", state: "online" },
      { id: "third", name: "电脑", origin: "https://three.ts.net", state: "pending" },
      { id: "fourth", name: "主机", origin: "https://four.ts.net", state: "unauthorized" },
      { id: "fifth", name: "家里", origin: "https://five.ts.net", state: "checking" },
    ]} />);
  const trigger = within(container).getByRole("button", { name: /切换工作区.*办公室.*two.ts.net/ });
  trigger.focus();
  fireEvent.click(trigger);
  return { ...callbacks, trigger, container };
}

const button = (name: string | RegExp) => screen.getByRole("button", { name }) as HTMLButtonElement;
it("opens outside the sidebar, distinguishes identical names and switches by ID with focus restored", () => {
  const { container, trigger, onSelect, onRefresh } = setup(true);
  expect(container.contains(screen.getByRole("dialog"))).toBe(false);
  const active = button(/^办公室.*在线.*two.ts.net/);
  expect(active.getAttribute("aria-current")).toBe("true");
  expect(document.activeElement).toBe(active);
  for (const state of ["离线", "等待确认", "未授权", "检查中"]) expect(screen.getByText(state)).toBeTruthy();
  expect(onRefresh).toHaveBeenCalledOnce();
  fireEvent.click(button("刷新工作区"));
  expect(onRefresh).toHaveBeenCalledTimes(2);
  fireEvent.click(button(/^办公室.*one.ts.net/));
  expect(onSelect).toHaveBeenCalledWith("first");
  expect(document.activeElement).toBe(trigger);
  fireEvent.click(trigger);
  fireEvent.click(button("全部工作区"));
  expect(onSelect).toHaveBeenLastCalledWith("all");
  fireEvent.click(trigger);
  fireEvent.click(button(/^笔记本/));
  expect(onSelect).toHaveBeenLastCalledWith("local");
});

it("opens a discovered workspace directly without a code or dialog", () => {
  const { onAdd } = setup();
  fireEvent.click(button(/^mac.*mac.home.ts.net/));
  expect(onAdd).toHaveBeenCalledWith("https://mac.home.ts.net");
  expect(screen.queryByRole("dialog")).toBeNull();
});

it("protects the local workspace and confirms removal of the selected remote only", async () => {
  const { onForget, trigger } = setup();
  expect(screen.queryByRole("button", { name: /移除 笔记本/ })).toBeNull();
  fireEvent.click(button(/移除 办公室.*two.ts.net/));
  expect(screen.getByText("https://two.ts.net")).toBeTruthy();
  expect(document.activeElement).toBe(button("取消"));
  fireEvent.keyDown(screen.getByRole("dialog"), { key: "Escape" });
  expect(onForget).not.toHaveBeenCalled();
  fireEvent.click(button(/移除 办公室.*two.ts.net/));
  fireEvent.click(button("确认移除"));
  expect(onForget).toHaveBeenCalledWith("second");
  expect(await screen.findByRole("dialog", { name: "切换工作区" })).toBeTruthy();
  fireEvent.keyDown(screen.getByRole("dialog"), { key: "Escape" });
  expect(document.activeElement).toBe(trigger);
});

it("keeps the mobile entry identifiable and prevents adding the same origin again", () => {
  const origin = "https://main.tail.ts.net";
  render(<WorkspaceSwitcher activeId="local" workspaces={[
    { id: "local", name: "主电脑", origin, state: "online" },
  ]} hosts={[origin]} onAdd={vi.fn()} onSelect={vi.fn()} onRefresh={vi.fn()} onForget={vi.fn()} />);
  fireEvent.click(button(/切换工作区.*主电脑/));
  expect(button(/^主电脑.*main.tail.ts.net/).getAttribute("aria-current")).toBe("true");
  expect(screen.queryByRole("button", { name: /移除/ })).toBeNull();
  expect(screen.getAllByText(origin)).toHaveLength(1);
});
