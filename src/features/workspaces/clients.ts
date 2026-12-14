import { createMobileApi, fetchRemote } from "../../mobile/api";
import { MobileError, type MobileApi, type ObjectKind } from "../../mobile/contracts";

export type Connection = "checking" | "online" | "pending" | "unauthorized" | "offline";
export type Destination = { kind: ObjectKind; id?: string; title?: string; projectId?: string };
export type Lists = Pick<MobileApi, "sessions" | "agents" | "tasks" | "projects" | "running">;
export interface ClientProvider {
  connect(origin: string): MobileApi;
  forget(origin: string): Promise<void>;
  discover(): Promise<string[]>;
  local?: Lists;
}

// An origin is the routing key. Never interpret a display name, object ID or URL
// supplied by an API response as a new destination.
export function normalizeOrigin(value: string): string {
  const url = value.trim().toLowerCase().replace(/\/$/, "");
  if (!/^https:\/\/(?:[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?\.){2,}ts\.net$/.test(url)
    || url.length > 261 || url === location.origin) throw new Error("请使用另一台电脑的 Tailscale HTTPS 地址。");
  return url;
}

type Grant = { revision: number; token?: string };
// A late response from another tab cannot undo a newer pair, logout or removal.
// Keep a tombstone without any secret so "absent → absent" also invalidates an in-flight pair.
function tokenStore(origin: string, change?: { expected?: number; token?: string }) {
  return new Promise<Grant>((resolve, reject) => {
    const failed = () => reject(new Error("浏览器无法保存设备授权，请允许此网站使用本机存储。"));
    const open = indexedDB.open("noending.devices", 1);
    open.onupgradeneeded = () => open.result.createObjectStore("access");
    open.onerror = failed;
    open.onsuccess = () => {
      const db = open.result;
      try {
        const tx = db.transaction("access", change === undefined ? "readonly" : "readwrite");
        const store = tx.objectStore("access");
        let result: Grant;
        const read = store.get(origin);
        read.onsuccess = () => {
          result = read.result ?? { revision: 0 };
          if (!change) return;
          if (change.expected !== undefined && change.expected !== result.revision) {
            tx.abort();
            return;
          }
          result = { revision: result.revision + 1, token: change.token };
          store.put(result, origin);
        };
        tx.oncomplete = () => resolve(result);
        tx.onabort = failed;
      } catch { failed(); }
      finally { db.close(); }
    };
  });
}

export function browserProvider(original: MobileApi, store = tokenStore): ClientProvider {
  return {
    discover: () => original.hosts?.() ?? Promise.resolve([]),
    forget: async origin => { await store(normalizeOrigin(origin), {}); },
    connect(value) {
      const origin = normalizeOrigin(value);
      return createMobileApi(async <T>(path: string, body?: unknown, device?: string) => {
        const { token, revision } = await store(origin);
        if (path === "/pair") {
          const result = await fetchRemote<{ token: string; state: string }>(path, body, { origin });
          if (result.state !== "pending" || !/^[a-f0-9]{64}$/.test(result.token)) {
            throw new MobileError("此工作区不支持跨设备连接，请先更新 NoEnding。", 400);
          }
          await store(origin, { expected: revision, token: result.token });
          return { state: result.state } as T;
        }
        if (!token && path !== "/status") throw new MobileError("请重新授权设备。", 401);
        const data = await fetchRemote<T>(path, body, { origin, token }, device);
        if (path === "/logout") await store(origin, { expected: revision });
        return data;
      }, origin);
    },
  };
}
