import { invoke } from "@tauri-apps/api/core";

export type RemoteDevice = { id: string; name: string; created_at: string; client_origin?: string; allow_project_files?: boolean };
export type PairRequest = { id: string; name: string; expires_at: string; client_origin?: string };
export type PairTicket = { code: string; expires_at: string; pairing_id: string };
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
  pairing: PairRequest | null;
  error: string | null;
};
export interface RemoteSettingsApi {
  state(): Promise<RemoteSettingsState>;
  setStartOnLaunch(enabled: boolean): Promise<RemoteSettingsState>;
  probe(): Promise<RemoteSettingsState>;
  start(): Promise<RemoteSettingsState>;
  stop(): Promise<RemoteSettingsState>;
  createPair(): Promise<PairTicket>;
  cancelPair(id: string): Promise<RemoteSettingsState>;
  decidePair(id: string, accept: boolean, allowProjectFiles?: boolean): Promise<RemoteSettingsState>;
  revoke(id: string): Promise<RemoteSettingsState>;
}
export const remoteSettingsClient: RemoteSettingsApi = {
  state: () => invoke("remote_status"),
  setStartOnLaunch: enabled => invoke("remote_set_start_on_launch", { enabled }),
  probe: () => invoke("remote_probe_tailscale"),
  start: () => invoke("remote_start"),
  stop: () => invoke("remote_stop"),
  createPair: () => invoke("remote_create_pairing"),
  cancelPair: pairingId => invoke("remote_cancel_pairing", { pairingId }),
  decidePair: (pairingId, accept, allowProjectFiles) => invoke(accept ? "remote_approve_pairing" : "remote_cancel_pairing", { pairingId, ...(allowProjectFiles && { allowProjectFiles }) }),
  revoke: deviceId => invoke("remote_revoke_device", { deviceId }),
};
