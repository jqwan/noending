import { MobileError, type MobileApi } from "./contracts";

const endpoint = "/api/v1";
const enc = encodeURIComponent;
function query(values: Record<string, string | number | undefined>): string {
  const params = new URLSearchParams();
  for (const [key, value] of Object.entries(values)) if (value !== undefined) params.set(key, String(value));
  const value = params.toString();
  return value ? "?" + value : "";
}
export type Requester = <T>(path: string, body?: unknown, device?: string) => Promise<T>;
type Envelope = { ok: boolean; data?: unknown; error?: { message?: string; code?: string } };
export function unwrap<T>(json: Envelope, status?: number): T {
  if (!json?.ok || (status && status >= 400)) {
    const code = json?.error?.code;
    const fallback = code === "not_found" ? 404 : code === "unauthorized" || code === "device_mismatch" ? 401 : code === "forbidden" ? 403 : 400;
    throw new MobileError(json?.error?.message || "请求失败，请稍后重试。", status ?? fallback, code);
  }
  return json.data as T;
}

export async function fetchRemote<T>(path: string, body?: unknown, client?: { origin: string; token?: string }, device?: string): Promise<T> {
  const controller = new AbortController();
  const timeout = window.setTimeout(() => controller.abort(), 12000);
  try {
    const response = await fetch((client?.origin ?? "") + endpoint + path, {
      method: body === undefined ? "GET" : "POST", credentials: client ? "omit" : "same-origin",
      cache: "no-store", redirect: "error", signal: controller.signal,
      headers: !client && !device && body === undefined ? undefined : {
        ...(device && { "X-NoEnding-Device": device }),
        ...(body !== undefined && { "Content-Type": "application/json" }),
        ...(client && { "X-NoEnding-Client": "v1" }),
        ...(client?.token && { Authorization: "Bearer " + client.token }),
      },
      body: body === undefined ? undefined : JSON.stringify(body),
    });
    let json;
    try { json = await response.json(); }
    catch { throw new MobileError("服务响应不可用，请检查连接。", response.status); }
    return unwrap<T>(json, response.status);
  } catch (e) {
    if (e instanceof MobileError) throw e;
    throw new MobileError("暂时无法连接电脑，请检查 Tailscale 和桌面服务。", 0);
  } finally { window.clearTimeout(timeout); }
}
const sessionPath = (id: string) => "/sessions/" + enc(id);
const mailboxPath = (id: string) => sessionPath(id) + "/mailbox";
export function createMobileApi(send: Requester, workspaceKey?: string, device?: string): MobileApi {
  const request: Requester = (path, body) => send(path, body, device);
  return {
    workspaceKey: device ? (workspaceKey ?? "local") + "." + device : workspaceKey,
    forDevice: id => createMobileApi(send, workspaceKey, id),
    hosts: () => request("/hosts"),
    files: (id, body) => request("/projects/" + enc(id) + "/files", body),
    status: () => request("/status"),
    pair: (code, name) => request("/pair", { code, name }),
    logout: () => request("/logout", {}),
    running: () => request("/running"),
    agents: () => request("/agents"),
    sessions: projectId => request("/sessions" + query({ project_id: projectId, limit: 100 })),
    session: id => request(sessionPath(id)),
    history: (id, params) => request(sessionPath(id) + "/messages" + query({ ...params, limit: 60 })),
    mailbox: (id, cursor) => request(mailboxPath(id) + query({ cursor, limit: 50 })),
    send: (intent, body) => request(mailboxPath(intent.target), { request_id: intent.request_id, body }),
    sendMessage: (intent, body) => request(sessionPath(intent.target) + "/terminal-message", { request_id: intent.request_id, body, delivery: intent.delivery }),
    resume: intent => request(sessionPath(intent.target) + "/resume", { request_id: intent.request_id }),
    receipt: id => request("/requests/" + enc(id)),
    projects: () => request("/projects"),
    project: id => request("/projects/" + enc(id)),
    tasks: projectId => request("/tasks" + query({ project_id: projectId })),
    task: id => request("/tasks/" + enc(id)),
  };
}
export const mobileApi = createMobileApi((path, body, device) => fetchRemote(path, body, undefined, device));
