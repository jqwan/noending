import { invoke } from "@tauri-apps/api/core";

export type RemoteDevice = {
  id: string; name: string; account: string; created_at: string; own: boolean;
  access: "pending" | "approved" | "blocked"; allow_project_files: boolean; allow_terminal_control?: boolean;
};
export type RemoteSettingsState = {
  enabled: boolean;
  start_on_launch: boolean;
  local_port: number | null;
  access_url: string | null;
  tailscale: {
    state: "unknown" | "not_installed" | "not_logged_in" | "unavailable" | "ready" | "serve_needed" | "conflict";
    message: string;
    dns_name: string | null;
  };
  devices: RemoteDevice[];
  account: string | null;
  auto_connect: boolean;
  error: string | null;
};
export interface RemoteSettingsApi {
  state(): Promise<RemoteSettingsState>;
  setStartOnLaunch(enabled: boolean): Promise<RemoteSettingsState>;
  probe(): Promise<RemoteSettingsState>;
  start(): Promise<RemoteSettingsState>;
  stop(): Promise<RemoteSettingsState>;
  setAccess(account: string, enabled: boolean, deviceId?: string, allowProjectFiles?: boolean, allowTerminalControl?: boolean): Promise<RemoteSettingsState>;
}
export const remoteSettingsClient: RemoteSettingsApi = {
  state: () => invoke("remote_status"),
  setStartOnLaunch: enabled => invoke("remote_set_start_on_launch", { enabled }),
  probe: () => invoke("remote_probe_tailscale"),
  start: () => invoke("remote_start"),
  stop: () => invoke("remote_stop"),
  setAccess: (account, enabled, deviceId, allowProjectFiles, allowTerminalControl) =>
    invoke("remote_set_access", { account, enabled, deviceId, allowProjectFiles, allowTerminalControl }),
};
