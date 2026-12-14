import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import WorkspaceSwitcher from "./WorkspaceSwitcher";

afterEach(cleanup);

function setup(compact = false) {
  const callbacks = {
    onSelect: vi.fn(), onRefresh: vi.fn(),
    onAdd: vi.fn(async (_origin: string, _name: string, _code: string) => {}),
    onForget: vi.fn(async (_id: string) => {}),
  };
  const { container } = render(<WorkspaceSwitcher {...callbacks} compact={compact} activeId="second"
    hosts={["MAC.home.ts.net", "https://mac.home.ts.net/", "wrong.example", "http://bad.ts.net"]}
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
const input = (name: string | RegExp) => screen.getByRole("textbox", { name }) as HTMLInputElement;
const fill = (label: string | RegExp, value: string) => fireEvent.change(input(label), { target: { value } });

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

it("filters discovered devices and only submits a complete, normalized request once", async () => {
  const { onAdd, onRefresh } = setup();
  let finish!: () => void;
  onAdd.mockReturnValueOnce(new Promise<void>(resolve => { finish = resolve; }));
  fireEvent.click(button("添加工作区"));
  expect(document.activeElement).toBe(input("工作区地址"));
  const devices = screen.getByRole("combobox", { name: "选择设备" });
  const options = within(devices).getAllByRole("option");
  expect(options.map(option => option.textContent)).toEqual(["选择设备", "mac.home.ts.net"]);
  fireEvent.change(devices, { target: { value: "https://mac.home.ts.net" } });
  expect(input("工作区地址").value).toBe("https://mac.home.ts.net");
  fill("设备名称", " 我的手机 ");
  fill("授权码", "1234567z");
  expect(button("连接工作区").disabled).toBe(true);
  fill("授权码", "ab12 cd34");
  expect(fireEvent.keyDown(input("授权码"), { key: "Enter", isComposing: true })).toBe(false);
  expect(onAdd).not.toHaveBeenCalled();
  fireEvent.click(button("连接工作区"));
  expect(onAdd).toHaveBeenCalledWith("https://mac.home.ts.net", "我的手机", "AB12CD34");
  fireEvent.click(button("正在连接…"));
  fireEvent.keyDown(screen.getByRole("dialog"), { key: "Escape" });
  expect(button("取消").disabled).toBe(true);
  expect(onAdd).toHaveBeenCalledOnce();
  await act(async () => finish());
  expect(screen.getByRole("dialog", { name: "切换工作区" })).toBeTruthy();
  fireEvent.click(button("添加工作区"));
  expect(input("授权码").value).toBe("");
  expect(onRefresh).toHaveBeenCalledOnce();
});

it("checks manual origins, clears the code on destination change and hides sensitive failures on retry", async () => {
  const { onAdd } = setup();
  onAdd.mockRejectedValueOnce(new Error("request contained 00FF1234"));
  fireEvent.click(button("添加工作区"));
  fill("设备名称", "手机");
  for (const host of ["http://a.ts.net", "https://a.ts.net.evil", "https://a@b.ts.net", "https://a.ts.net/path", "https://a.ts.net:9090"]) {
    fill("工作区地址", host);
    fill("授权码", "00FF1234");
    expect(button("连接工作区").disabled).toBe(true);
  }
  fill("工作区地址", " https://My-PC.tail.ts.net/ ");
  expect(input("授权码").value).toBe("");
  fill("授权码", "00FF1234");
  fireEvent.click(button("连接工作区"));
  const error = await screen.findByRole("alert");
  expect(document.activeElement).toBe(error);
  expect(error.textContent).not.toContain("00FF1234");
  expect(onAdd).toHaveBeenCalledWith("https://my-pc.tail.ts.net", "手机", "00FF1234");
  fireEvent.click(button("连接工作区"));
  expect(await screen.findByRole("dialog", { name: "切换工作区" })).toBeTruthy();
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
  fireEvent.click(button("添加工作区"));
  expect(screen.queryByRole("combobox")).toBeNull();
  fill("工作区地址", origin + "/");
  fill("设备名称", "手机");
  fill("授权码", "ABCDEF12");
  expect(screen.getByRole("alert").textContent).toContain("已添加");
  expect(button("连接工作区").disabled).toBe(true);
});
