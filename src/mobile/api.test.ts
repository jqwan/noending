import { afterEach, expect, it, vi } from "vitest";
import { mobileApi } from "./api";
import { MobileError } from "./contracts";

afterEach(() => vi.unstubAllGlobals());
const good = (data: unknown) => new Response(JSON.stringify({ ok: true, data }), { status: 200 });

it("uses the independent same-origin API paths, no cache and no reusable token", async () => {
  const fetcher = vi.fn().mockImplementation(async () => good({ authorized: true }));
  vi.stubGlobal("fetch", fetcher);
  await mobileApi.status();
  expect(fetcher.mock.calls[0][0]).toBe("/api/v1/status");
  expect(fetcher.mock.calls[0][1]).toMatchObject({ method: "GET", credentials: "same-origin", cache: "no-store", redirect: "error" });
  await mobileApi.history("session/id", { after_ordinal: 60 });
  expect(fetcher.mock.calls[1][0]).toBe("/api/v1/sessions/session%2Fid/messages?after_ordinal=60&limit=60");
  await mobileApi.mailbox("session/id");
  expect(fetcher.mock.calls[2][0]).toBe("/api/v1/sessions/session%2Fid/mailbox?limit=50");
  expect(fetcher.mock.calls[2][1].method).toBe("GET");
  await mobileApi.sendMessage({ request_id: "direct", kind: "session", target: "session/id", action: "message", delivery: "steer" }, "直接消息");
  expect(fetcher.mock.calls[3][0]).toBe("/api/v1/sessions/session%2Fid/terminal-message");
  expect(JSON.parse(fetcher.mock.calls[3][1].body)).toEqual({ request_id: "direct", body: "直接消息", delivery: "steer" });
  await mobileApi.send({ request_id: "mail", kind: "session", target: "session/id", action: "send" }, "用户信件");
  expect(fetcher.mock.calls[4][0]).toBe("/api/v1/sessions/session%2Fid/mailbox");
  expect(JSON.parse(fetcher.mock.calls[4][1].body)).toEqual({ request_id: "mail", body: "用户信件" });
  await mobileApi.requestAccess();
  expect(fetcher.mock.calls[5][0]).toBe("/api/v1/access");
  expect(JSON.parse(fetcher.mock.calls[5][1].body)).toEqual({});
  await mobileApi.mailbox("session/id", 42, "task");
  expect(fetcher.mock.calls[6][0]).toBe("/api/v1/sessions/session%2Fid/mailbox?cursor=42&limit=50&filter=task");
});

it("reads session task-work summaries through the exact session route", async () => {
  const fetcher = vi.fn().mockResolvedValue(good([]));
  vi.stubGlobal("fetch", fetcher);
  await mobileApi.sessionTaskWork("session/id");
  expect(fetcher.mock.calls[0][0]).toBe("/api/v1/sessions/session%2Fid/task-work");
  expect(fetcher.mock.calls[0][1].method).toBe("GET");
});

it("distinguishes a server rejection, a missing receipt and lost connection", async () => {
  const fetcher = vi.fn()
    .mockResolvedValueOnce(new Response(JSON.stringify({ ok: false, error: { code: "unauthorized", message: "设备授权已失效" } }), { status: 401 }))
    .mockResolvedValueOnce(new Response(JSON.stringify({ ok: false, error: { code: "not_found", message: "请求不存在" } }), { status: 404 }))
    .mockRejectedValueOnce(new Error("network down"));
  vi.stubGlobal("fetch", fetcher);
  await expect(mobileApi.sessions()).rejects.toMatchObject({ status: 401, code: "unauthorized" });
  await expect(mobileApi.receipt("req")).rejects.toMatchObject({ status: 404, code: "not_found" });
  await expect(mobileApi.status()).rejects.toBeInstanceOf(MobileError);
});

it("cancels a stalled status read independently of a write and gives discovery time to connect", async () => {
  vi.useFakeTimers();
  try {
    const fetcher = vi.fn((url: string, init: RequestInit) => new Promise<Response>((resolve, reject) => {
      init.signal?.addEventListener("abort", () => reject(new Error("aborted")));
      if (url.endsWith("/access")) setTimeout(() => resolve(good({ pairing_state: "pending" })), 100);
      if (url.endsWith("/discover")) setTimeout(() => resolve(good({ service: "noending", version: 1 })), 16000);
    }));
    vi.stubGlobal("fetch", fetcher);
    const old = new AbortController();
    const check = mobileApi.status(old.signal);
    const send = mobileApi.requestAccess();
    const discover = mobileApi.discover();
    old.abort();
    await expect(check).rejects.toBeInstanceOf(MobileError);
    await vi.advanceTimersByTimeAsync(16000);
    await expect(send).resolves.toMatchObject({ pairing_state: "pending" });
    await expect(discover).resolves.toMatchObject({ service: "noending" });
    expect(fetcher).toHaveBeenCalledTimes(3);
  } finally { vi.useRealTimers(); }
});

it("allows a slow mobile handshake without extending or replaying a write", async () => {
  vi.useFakeTimers();
  try {
    const fetcher = vi.fn((url: string, init: RequestInit) => new Promise<Response>((resolve, reject) => {
      init.signal?.addEventListener("abort", () => reject(new Error("aborted")));
      if (url.endsWith("/status")) setTimeout(() => resolve(good({ authorized: true })), 15500);
    }));
    vi.stubGlobal("fetch", fetcher);
    const status = mobileApi.status();
    const write = expect(mobileApi.requestAccess()).rejects.toMatchObject({ code: "timeout" });
    const hosts = expect(mobileApi.hosts!()).rejects.toMatchObject({ code: "timeout" });
    await vi.advanceTimersByTimeAsync(12000);
    await write;
    expect(fetcher.mock.calls[2][1].signal?.aborted).toBe(false);
    await vi.advanceTimersByTimeAsync(8000);
    await expect(status).resolves.toMatchObject({ authorized: true });
    await hosts;
    expect(fetcher).toHaveBeenCalledTimes(3);
  } finally { vi.useRealTimers(); }
});
