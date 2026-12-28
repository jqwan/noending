import { MobileError, type MobileApi } from "./contracts";

const endpoint = "/api/v1";
const enc = encodeURIComponent;
function query(values: Record<string, string | number | undefined>): string {
  const params = new URLSearchParams();
  for (const [key, value] of Object.entries(values)) if (value !== undefined) params.set(key, String(value));
  const value = params.toString();
  return value ? "?" + value : "";
}
export type Requester = <T>(path: string, body?: unknown, device?: string, signal?: AbortSignal) => Promise<T>;
type Envelope = { ok: boolean; data?: unknown; error?: { message?: string; code?: string } };
export function unwrap<T>(json: Envelope, status?: number): T {
  if (!json?.ok || (status && status >= 400)) {
    const code = json?.error?.code;
    const fallback = code === "not_found" ? 404 : code === "unauthorized" || code === "device_mismatch" ? 401 : code === "forbidden" ? 403 : 400;
    throw new MobileError(json?.error?.message || "请求失败，请稍后重试。", status ?? fallback, code);
  }
  return json.data as T;
}

export async function fetchRemote<T>(path: string, body?: unknown, client?: { origin: string }, device?: string, signal?: AbortSignal): Promise<T> {
  const controller = new AbortController();
  const cancel = () => controller.abort();
  if (signal?.aborted) cancel();
  else signal?.addEventListener("abort", cancel, { once: true });
  // Allow a cold private route to come up. Writes keep their original deadline.
  const handshake = path === "/hosts" || path === "/discover" || path === "/status";
  const timeout = window.setTimeout(() => controller.abort(), handshake ? 20000 : 12000);
  try {
    const response = await fetch((client?.origin ?? "") + endpoint + path, {
      method: body === undefined ? "GET" : "POST", credentials: client ? "omit" : "same-origin",
      cache: "no-store", redirect: "error", signal: controller.signal,
      headers: !client && !device && body === undefined ? undefined : {
        ...(device && { "X-NoEnding-Device": device }),
        ...(body !== undefined && { "Content-Type": "application/json" }),
        ...(client && { "X-NoEnding-Client": "v1" }),
      },
      body: body === undefined ? undefined : JSON.stringify(body),
    });
    let json;
    try { json = await response.json(); }
    catch (error) {
      if (controller.signal.aborted) throw error;
      throw new MobileError("电脑暂时没有返回有效响应。", response.status);
    }
    return unwrap<T>(json, response.status);
  } catch (e) {
    if (e instanceof MobileError) throw e;
    if (controller.signal.aborted) throw new MobileError("连接超时。", 0, "timeout");
    throw new MobileError("无法连接到目标工作区，请检查私网连接和电脑上的联机服务。", 0, "network");
  } finally {
    window.clearTimeout(timeout);
    signal?.removeEventListener("abort", cancel);
  }
}
const sessionPath = (id: string) => "/sessions/" + enc(id);
const mailboxPath = (id: string) => sessionPath(id) + "/mailbox";
export function createMobileApi(send: Requester, workspaceKey?: string, device?: string): MobileApi {
  const request: Requester = (path, body) => send(path, body, device);
  return {
    workspaceKey: device ? (workspaceKey ?? "local") + "." + device : workspaceKey,
    forDevice: id => createMobileApi(send, workspaceKey, id),
    directoryVersion: () => request("/directory-version"),
    searchHistory: (q, session_id, before_ordinal) => request("/history-search" + query({ q, session_id, before_ordinal })),
    hosts: () => request("/hosts"),
    status: signal => send("/status", undefined, device, signal),
    discover: () => request("/discover"),
    requestAccess: () => request("/access", {}),
    running: () => request("/running"),
    agents: () => request("/agents"),
    sessions: (projectId, offset, resume) => request("/sessions" + query({ project_id: projectId, limit: 100, offset, resume: resume ? 1 : undefined })),
    session: id => request(sessionPath(id)),
    history: (id, params) => request(sessionPath(id) + "/messages" + query({ ...params, limit: 60 })),
    mailbox: (id, cursor, filter) => request(mailboxPath(id) + query({ cursor, limit: 50, filter })),
    send: (intent, body) => request(mailboxPath(intent.target), { request_id: intent.request_id, body }),
    sendMessage: (intent, body) => request(sessionPath(intent.target) + "/terminal-message", {
      request_id: intent.request_id, body, delivery: intent.delivery,
      ...(intent.resume_if_needed === true ? { resume_if_needed: true } : {}),
    }),
    resume: intent => request(sessionPath(intent.target) + "/resume", { request_id: intent.request_id }),
    receipt: id => request("/requests/" + enc(id)),
    projects: () => request("/projects"),
    project: id => request("/projects/" + enc(id)),
    tasks: projectId => request("/tasks" + query({ project_id: projectId })),
    task: id => request("/tasks/" + enc(id)),
    sessionDispatchStatus: id => request(sessionPath(id) + "/dispatch-status"),
    sessionTaskWork: id => request(sessionPath(id) + "/task-work"),
  };
}
export const mobileApi = createMobileApi((path, body, device, signal) => fetchRemote(path, body, undefined, device, signal));
