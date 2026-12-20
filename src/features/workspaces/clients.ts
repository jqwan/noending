import { createMobileApi, fetchRemote } from "../../mobile/api";
import { type MobileApi, type ObjectKind } from "../../mobile/contracts";

export type Connection = "checking" | "online" | "pending" | "unauthorized" | "offline";
export type Destination = { kind: ObjectKind; id?: string; title?: string; projectId?: string;
  create?: boolean;
  entry?: "terminal" | "conversation" | "detail" | "mailbox";
  messageAnchor?: { id: string; requestId: number; ordinal?: number };
};
export type Lists = Pick<MobileApi, "sessions" | "agents" | "tasks" | "projects" | "running">;
export interface ClientProvider {
  connect(origin: string): MobileApi;
  discover(): Promise<string[]>;
}

// An origin is the routing key. Never interpret a display name, object ID or URL
// supplied by an API response as a new destination.
export function normalizeOrigin(value: string): string {
  const url = value.trim().toLowerCase().replace(/\/$/, "");
  if (!/^https:\/\/(?:[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?\.){2,}ts\.net$/.test(url)
    || url.length > 261 || url === location.origin) throw new Error("请使用另一台电脑的 Tailscale HTTPS 地址。");
  return url;
}

export function browserProvider(original: MobileApi): ClientProvider {
  return {
    discover: () => original.hosts?.() ?? Promise.resolve([]),
    connect(value) {
      const origin = normalizeOrigin(value);
      return createMobileApi(<T>(path: string, body?: unknown, device?: string, signal?: AbortSignal) =>
        fetchRemote<T>(path, body, { origin }, device, signal), origin);
    },
  };
}
