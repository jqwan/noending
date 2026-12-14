import { invoke } from "@tauri-apps/api/core";
import { createMobileApi, unwrap } from "../../mobile/api";
import { MobileError } from "../../mobile/contracts";
import { normalizeOrigin, type ClientProvider } from "./clients";

export const desktopProvider: ClientProvider = {
  discover: () => invoke("remote_client_hosts"),
  forget: origin => invoke("remote_client_forget", { origin: normalizeOrigin(origin) }),
  connect(value) {
    const origin = normalizeOrigin(value);
    return createMobileApi(async <T>(path: string, body?: unknown, deviceId?: string) => {
      try {
        return unwrap<T>(await invoke("remote_client_request", { origin, path, body: body ?? null, deviceId }));
      } catch (error) {
        if (error instanceof MobileError) throw error;
        throw new MobileError(typeof error === "string" ? error : "无法连接目标工作区。", 0);
      }
    }, origin);
  },
  local: {
    running: () => invoke("remote_local_list", { kind: "running" }),
    sessions: () => invoke("remote_local_list", { kind: "session" }),
    tasks: () => invoke("remote_local_list", { kind: "task" }),
    projects: () => invoke("remote_local_list", { kind: "project" }),
    agents: () => invoke("remote_local_list", { kind: "agent" }),
  },
};
