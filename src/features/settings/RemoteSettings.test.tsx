import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import RemoteSettings from "./RemoteSettings";
import type { RemoteSettingsApi, RemoteSettingsState } from "./remoteSettingsTypes";

vi.mock("qrcode", () => ({ default: { toDataURL: vi.fn().mockResolvedValue("data:image/png;base64,QR") } }));
vi.mock("../../api", () => ({ api: { workspaceLinks: vi.fn(async () => ({ links: [], invitation: null, pending: null })) } }));
const off: RemoteSettingsState = {
  enabled: false, start_on_launch: false, access_url: null, local_port: null, devices: [], account: null, auto_connect: false, error: null,
  tailscale: { state: "not_logged_in", message: "需要登录", dns_name: null },
};
const ready: RemoteSettingsState = {
  ...off, account: "owner", enabled: true, local_port: 37624, access_url: "https://testing.ts.net/mobile/",
  tailscale: { state: "ready", message: "已检测", dns_name: "testing.ts.net" },
};
function mock(initial = off) {
  let state = initial;
  const client: RemoteSettingsApi = {
    state: vi.fn(async () => state), probe: vi.fn(async () => state),
    setStartOnLaunch: vi.fn(async enabled => state = { ...state, start_on_launch: enabled }),
    start: vi.fn(async () => state = { ...ready, start_on_launch: state.start_on_launch }),
    stop: vi.fn(async () => state = { ...state, enabled: false, access_url: null }),
    setAccess: vi.fn(async (_account, enabled, id, files, terminal) => state = id ? {
      ...state, devices: state.devices.map(d => d.id === id ? { ...d, access: enabled ? "approved" as const : "blocked" as const, allow_project_files: !!files, allow_terminal_control: !!terminal } : d)
    } : { ...state, auto_connect: enabled }),
  };
  return { client, set: (value: RemoteSettingsState) => { state = value; } };
}
afterEach(() => { cleanup(); vi.useRealTimers(); });

function expand() {
  fireEvent.click(screen.getByRole("button", { name: "远程联机" }));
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

it("enables the current account separately and shares only the URL", async () => {
  const { client } = mock(ready);
  render(<RemoteSettings client={client} />);
  expand();
  fireEvent.click(await screen.findByRole("checkbox", { name: /允许同账号设备直连/, checked: false }));
  await screen.findByRole("checkbox", { name: /允许同账号设备直连/, checked: true });
  expect(client.setAccess).toHaveBeenCalledWith("owner", true, undefined, undefined, false);
  fireEvent.click(screen.getByRole("button", { name: "手机访问" }));
  await screen.findByRole("img", { name: "手机访问地址二维码" });
  const qr = await import("qrcode");
  await waitFor(() => expect(qr.default.toDataURL).toHaveBeenCalledWith(ready.access_url, expect.anything()));
  expect(screen.queryByText(/配对码/)).toBeNull();
});

it("puts requests before connected and blocked devices without changing the source order", async () => {
  const devices = (["blocked", "approved", "pending"] as const).map(access => ({
    id: access, name: "device-" + access, account: "guest", created_at: "", own: false, access, allow_project_files: false,
  }));
  const { client } = mock({ ...ready, devices });
  render(<RemoteSettings client={client} />);
  expand();
  const names = await screen.findAllByText(/^device-/);
  expect(names.map(node => node.textContent)).toEqual(["device-pending", "device-approved", "device-blocked"]);
  expect(devices.map(device => device.access)).toEqual(["blocked", "approved", "pending"]);
});

it("approves the identified guest, scopes file access and blocks the device", async () => {
  const { client } = mock({ ...ready, devices: [{ id: "node", name: "Phone", account: "guest", created_at: "", own: false, access: "pending", allow_project_files: false }] });
  render(<RemoteSettings client={client} />);
  expand();
  await screen.findByText(/guest.*待确认/);
  fireEvent.click(screen.getByRole("button", { name: "允许访问" }));
  const files = await screen.findByRole("checkbox", { name: /允许预览/, checked: false });
  expect(client.setAccess).toHaveBeenCalledWith("owner", true, "node", undefined, false);
  fireEvent.click(files);
  await screen.findByRole("checkbox", { name: /允许预览/, checked: true });
  expect(client.setAccess).toHaveBeenCalledWith("owner", true, "node", true, false);
  const terminal = screen.getByRole("checkbox", { name: /终端控制/, checked: false });
  fireEvent.click(terminal);
  expect(client.setAccess).not.toHaveBeenCalledWith("owner", true, "node", true, true);
  fireEvent.click(screen.getByRole("button", { name: "允许终端控制" }));
  await screen.findByRole("checkbox", { name: /终端控制/, checked: true });
  expect(client.setAccess).toHaveBeenCalledWith("owner", true, "node", true, true);
  fireEvent.click(files);
  await screen.findByRole("checkbox", { name: /允许预览/, checked: false });
  expect(client.setAccess).toHaveBeenCalledWith("owner", true, "node", false, true);
  fireEvent.click(screen.getByRole("button", { name: "阻止" }));
  await screen.findByText(/guest.*已阻止/);
  expect(client.setAccess).toHaveBeenCalledWith("owner", false, "node", undefined, false);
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

it("shows a configuration conflict without issuing a command or sharing a URL", async () => {
  const { client } = mock({ ...ready, access_url: null, tailscale: { state: "conflict", message: "现有服务占用", dns_name: null } });
  render(<RemoteSettings client={client} />);
  expand();
  await screen.findByText("现有 Serve 配置冲突");
  expect((screen.getByRole("button", { name: "手机访问" }) as HTMLButtonElement).disabled).toBe(true);
  fireEvent.click(screen.getByRole("button", { name: "联机配置指南" }));
  expect(screen.getByRole("dialog", { name: "联机配置指南" })).toBeTruthy();
  expect(screen.queryByText(/tailscale serve --bg/)).toBeNull();
  expect(client.start).not.toHaveBeenCalled();
});
