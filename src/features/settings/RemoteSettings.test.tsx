import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import RemoteSettings from "./RemoteSettings";
import type { RemoteSettingsApi, RemoteSettingsState } from "./remoteSettingsTypes";

vi.mock("qrcode", () => ({ default: { toDataURL: vi.fn().mockResolvedValue("data:image/png;base64,QR") } }));
vi.mock("../../api", () => ({ api: { workspaceLinks: vi.fn(async () => ({ links: [], invitation: null, pending: null })) } }));
const off: RemoteSettingsState = {
  enabled: false, start_on_launch: false, access_url: null, local_port: null, devices: [], pairing: null, error: null,
  tailscale: { state: "not_logged_in", message: "需要登录", dns_name: null },
};
const ready: RemoteSettingsState = {
  ...off, enabled: true, local_port: 37624, access_url: "https://testing.ts.net/mobile/",
  tailscale: { state: "ready", message: "已检测", dns_name: "testing.ts.net" },
};
function mock(initial = off) {
  let state = initial;
  const client: RemoteSettingsApi = {
    state: vi.fn(async () => state), probe: vi.fn(async () => state),
    setStartOnLaunch: vi.fn(async enabled => state = { ...state, start_on_launch: enabled }),
    start: vi.fn(async () => state = { ...ready, start_on_launch: state.start_on_launch }),
    stop: vi.fn(async () => state = { ...state, enabled: false, access_url: null }),
    createPair: vi.fn(async () => ({ code: "84C71AB3", pairing_id: "request-1", expires_at: new Date(Date.now() + 60000).toISOString() })),
    cancelPair: vi.fn(async () => state = { ...state, pairing: null }),
    decidePair: vi.fn(async (id, accept) => state = { ...state, pairing: null, devices: accept ? [{ id, name: "iPhone", created_at: "2026-01-01T00:00:00Z" }] : [] }),
    revoke: vi.fn(async id => state = { ...state, devices: state.devices.filter(d => d.id !== id) }),
  };
  return { client, set: (value: RemoteSettingsState) => { state = value; } };
}
afterEach(() => { cleanup(); vi.useRealTimers(); });

function expand() {
  fireEvent.click(screen.getByRole("button", { name: "远程联机" }));
}
function addDevice() {
  fireEvent.click(screen.getByRole("button", { name: "添加设备" }));
}

it("reads local status on expansion and polls only while the open service is visible", async () => {
  vi.useFakeTimers();
  const { client } = mock();
  render(<RemoteSettings client={client} />);
  expect(client.state).not.toHaveBeenCalled();
  await act(async () => expand());
  await act(async () => { await vi.advanceTimersByTimeAsync(6000); });
  expect(client.state).toHaveBeenCalledTimes(1);
  await act(async () => fireEvent.click(screen.getByRole("button", { name: "启用联机" })));
  await act(async () => { await vi.advanceTimersByTimeAsync(3000); });
  expect(client.state).toHaveBeenCalledTimes(2);
  await act(async () => expand());
  await act(async () => { await vi.advanceTimersByTimeAsync(6000); });
  expect(client.state).toHaveBeenCalledTimes(2);
  expect(client.probe).not.toHaveBeenCalled();
});

it("opens pairing on demand, approves devices and confirms revocation and stopping", async () => {
  const { client, set } = mock();
  render(<RemoteSettings client={client} />);
  expand();
  await screen.findByText("尚未登录 Tailscale");
  expect(client.start).not.toHaveBeenCalled();
  expect(screen.queryByRole("img", { name: "手机访问地址二维码" })).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "启用联机" }));
  await screen.findByRole("button", { name: "关闭联机" });
  addDevice();
  await screen.findByRole("img", { name: "手机访问地址二维码" });
  expect(screen.getByText("https://testing.ts.net/mobile/")).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: "生成配对码" }));
  await screen.findByText("84C71AB3");
  set({ ...ready, pairing: { id: "request-1", name: "iPhone", expires_at: "2099-01-01T00:00:00Z" } });
  fireEvent.click(screen.getByRole("button", { name: "关闭弹窗" }));
  fireEvent.click(screen.getByRole("button", { name: "重新检测远程联机" }));
  expect(client.probe).toHaveBeenCalledTimes(1);
  fireEvent.click(await screen.findByRole("button", { name: "确认设备" }));
  await screen.findByRole("button", { name: "撤销 iPhone 的授权" });
  expect(client.decidePair).toHaveBeenCalledWith("request-1", true);
  fireEvent.click(screen.getByRole("button", { name: "撤销 iPhone 的授权" }));
  const dialog = screen.getByRole("dialog");
  expect(client.revoke).not.toHaveBeenCalled();
  fireEvent.click(within(dialog).getByRole("button", { name: "撤销授权" }));
  await screen.findByText("暂无已授权设备。");
  expect(client.revoke).toHaveBeenCalledWith("request-1");
  fireEvent.click(screen.getByRole("button", { name: "关闭联机" }));
  expect(client.stop).not.toHaveBeenCalled();
  fireEvent.click(within(screen.getByRole("dialog")).getByRole("button", { name: "关闭联机" }));
  await screen.findByRole("button", { name: "启用联机" });
  expect(screen.queryByRole("img", { name: "手机访问地址二维码" })).toBeNull();
});

it("drops the old pairing code when the advertised address changes, even if it later returns", async () => {
  vi.useFakeTimers();
  const { client, set } = mock(ready);
  render(<RemoteSettings client={client} />);
  await act(async () => expand());
  await act(async () => addDevice());
  await act(async () => fireEvent.click(screen.getByRole("button", { name: "生成配对码" })));
  expect(screen.getByText("84C71AB3")).toBeTruthy();
  const changed = { ...ready, access_url: "https://second.ts.net/mobile/" };
  for (const state of [changed, ready]) {
    set(state);
    await act(async () => { await vi.advanceTimersByTimeAsync(3000); });
    expect(screen.getByText(state.access_url!)).toBeTruthy();
    expect(screen.queryByText("84C71AB3")).toBeNull();
    expect(screen.getByRole("button", { name: "生成配对码" })).toBeTruthy();
  }
});

it("saves startup recovery independently from manually starting and stopping this launch", async () => {
  const { client } = mock();
  const label = "启动 NoEnding 时自动恢复远程联机";
  const view = render(<RemoteSettings client={client} />);
  expand();
  const option = await screen.findByRole<HTMLInputElement>("checkbox", { name: label });
  expect(option.checked).toBe(false);
  fireEvent.click(option);
  await screen.findByRole("checkbox", { name: label, checked: true });
  expect(screen.getByRole("button", { name: "启用联机" })).toBeTruthy();
  view.unmount();
  render(<RemoteSettings client={client} />);
  expand();
  await screen.findByRole("checkbox", { name: label, checked: true });
  fireEvent.click(screen.getByRole("button", { name: "启用联机" }));
  fireEvent.click(await screen.findByRole("button", { name: "关闭联机" }));
  const dialog = screen.getByRole("dialog");
  expect(within(dialog).getByText(/下次启动 NoEnding 会重新尝试联机/)).toBeTruthy();
  fireEvent.click(within(dialog).getByRole("button", { name: "关闭联机" }));
  await screen.findByRole("button", { name: "启用联机" });
  fireEvent.click(screen.getByRole("checkbox", { name: label, checked: true }));
  await screen.findByRole("checkbox", { name: label, checked: false });
});

it("shows a configuration conflict without issuing a command or enabling pairing", async () => {
  const { client } = mock({ ...ready, access_url: null, tailscale: { state: "conflict", message: "现有服务占用", dns_name: null } });
  render(<RemoteSettings client={client} />);
  expand();
  await screen.findByText("现有 Serve 配置冲突");
  expect((screen.getByRole("button", { name: "添加设备" }) as HTMLButtonElement).disabled).toBe(true);
  fireEvent.click(screen.getByRole("button", { name: "联机配置指南" }));
  expect(screen.getByRole("dialog", { name: "联机配置指南" })).toBeTruthy();
  expect(screen.queryByText(/tailscale serve --bg/)).toBeNull();
  expect(client.start).not.toHaveBeenCalled();
});

it("allows canceling an active pairing and shows failed commands", async () => {
  const { client } = mock(ready);
  render(<RemoteSettings client={client} />);
  expand();
  await screen.findByRole("button", { name: "关闭联机" });
  addDevice();
  await screen.findByRole("img", { name: "手机访问地址二维码" });
  fireEvent.click(screen.getByRole("button", { name: "生成配对码" }));
  await screen.findByText("84C71AB3");
  fireEvent.click(screen.getByRole("button", { name: "取消配对" }));
  await waitFor(() => expect(screen.queryByText("84C71AB3")).toBeNull());
  expect(client.cancelPair).toHaveBeenCalledWith("request-1");
  vi.mocked(client.createPair).mockRejectedValueOnce(new Error("无法创建配对码"));
  fireEvent.click(screen.getByRole("button", { name: "生成配对码" }));
  await screen.findByRole("alert");
  expect(screen.getByText(/无法创建配对码/)).toBeTruthy();
});

it("keeps QR auto-fill out of the shareable URL and scopes file consent to the current approval", async () => {
  const qr = await import("qrcode");
  const { client, set } = mock(ready);
  render(<RemoteSettings client={client} />);
  await act(async () => expand());
  await act(async () => addDevice());
  await act(async () => fireEvent.click(screen.getByRole("button", { name: "生成配对码" })));
  expect(qr.default.toDataURL).toHaveBeenCalledWith(ready.access_url + "#pair=84C71AB3", expect.anything());
  expect(screen.getByText(ready.access_url!)).toBeTruthy();
  const pairing = { id: "r", name: "Mac", expires_at: new Date(Date.now() + 60000).toISOString(), client_origin: "https://a.test.ts.net" };
  set({ ...ready, pairing });
  fireEvent.click(screen.getByRole("button", { name: "重新检测远程联机" }));
  const files = await screen.findByRole("checkbox", { name: /允许预览普通项目文件/ });
  expect(files).toHaveProperty("checked", false);
  fireEvent.click(files);
  fireEvent.click(screen.getByRole("button", { name: "确认设备" }));
  await waitFor(() => expect(client.decidePair).toHaveBeenCalledWith("r", true, true));
});
