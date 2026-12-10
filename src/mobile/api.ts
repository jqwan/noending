import { MobileError, type MobileApi } from "./contracts";

const endpoint = "/api/v1";
const enc = encodeURIComponent;
function query(values: Record<string, string | number | undefined>): string {
  const params = new URLSearchParams();
  for (const [key, value] of Object.entries(values)) if (value !== undefined) params.set(key, String(value));
  const value = params.toString();
  return value ? "?" + value : "";
}
async function request<T>(path: string, body?: unknown): Promise<T> {
  const controller = new AbortController();
  const timeout = window.setTimeout(() => controller.abort(), 12000);
  try {
    const response = await fetch(endpoint + path, {
      method: body === undefined ? "GET" : "POST", credentials: "same-origin",
      cache: "no-store", redirect: "error", signal: controller.signal,
      headers: body === undefined ? undefined : { "Content-Type": "application/json" },
      body: body === undefined ? undefined : JSON.stringify(body),
    });
    let json;
    try { json = await response.json(); }
    catch { throw new MobileError("服务响应不可用，请检查连接。", response.status); }
    if (!response.ok || !json.ok) throw new MobileError(
      typeof json.error?.message === "string" ? json.error.message : "请求失败，请稍后重试。",
      response.status, json.error?.code,
    );
    return json.data as T;
  } catch (e) {
    if (e instanceof MobileError) throw e;
    throw new MobileError("暂时无法连接电脑，请检查 Tailscale 和桌面服务。", 0);
  } finally { window.clearTimeout(timeout); }
}
const sessionPath = (id: string) => "/sessions/" + enc(id);
const mailboxPath = (id: string) => sessionPath(id) + "/mailbox";
export const mobileApi: MobileApi = {
  status: () => request("/status"),
  pair: (code, name) => request("/pair", { code, name }),
  logout: () => request("/logout", {}),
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
