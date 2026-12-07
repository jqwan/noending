import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import RemoteSettings from "./RemoteSettings";
import type { RemoteSettingsApi, RemoteSettingsState } from "./remoteSettingsTypes";

vi.mock("qrcode", () => ({ default: { toDataURL: vi.fn().mockResolvedValue("data:image/png;base64,QR") } }));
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
afterEach(cleanup);

it("probes without enabling, shows private QR only after explicit start, approves device and requires confirmation to revoke/stop", async () => {
  const { client, set } = mock();
  render(<RemoteSettings client={client} />);
  await screen.findByText("尚未登录 Tailscale");
  expect(client.start).not.toHaveBeenCalled();
  expect(screen.queryByRole("img", { name: "手机访问地址二维码" })).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "启用联机" }));
  await screen.findByRole("img", { name: "手机访问地址二维码" });
  expect(screen.getByText("https://testing.ts.net/mobile/")).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: "生成配对码" }));
  await screen.findByText("84C71AB3");
  set({ ...ready, pairing: { id: "request-1", name: "iPhone", expires_at: "2099-01-01T00:00:00Z" } });
  fireEvent.click(screen.getByRole("button", { name: "重新检测远程联机" }));
  fireEvent.click(await screen.findByRole("button", { name: "确认设备" }));
  await screen.findByRole("button", { name: "撤销" });
  expect(client.decidePair).toHaveBeenCalledWith("request-1", true);
  fireEvent.click(screen.getByRole("button", { name: "撤销" }));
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

it("saves startup recovery independently from manually starting and stopping this launch", async () => {
  const { client } = mock();
  const label = "启动 NoEnding 时自动恢复远程联机";
  const view = render(<RemoteSettings client={client} />);
  const option = await screen.findByRole<HTMLInputElement>("checkbox", { name: label });
  expect(option.checked).toBe(false);
  fireEvent.click(option);
  await screen.findByRole("checkbox", { name: label, checked: true });
  expect(screen.getByRole("button", { name: "启用联机" })).toBeTruthy();
  view.unmount();
  render(<RemoteSettings client={client} />);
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
  await screen.findByText("现有 Serve 配置冲突");
  expect((screen.getByRole("button", { name: "生成配对码" }) as HTMLButtonElement).disabled).toBe(true);
  expect(screen.queryByText(/tailscale serve --bg/)).toBeNull();
  expect(client.start).not.toHaveBeenCalled();
});

it("allows canceling an active pairing and shows failed commands", async () => {
  const { client } = mock(ready);
  render(<RemoteSettings client={client} />);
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
