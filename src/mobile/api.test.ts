import { afterEach, expect, it, vi } from "vitest";
import { mobileApi } from "./api";
import { MobileError } from "./contracts";

afterEach(() => vi.unstubAllGlobals());
const good = (data: unknown) => new Response(JSON.stringify({ ok: true, data }), { status: 200 });

it("uses the independent same-origin API paths, no cache and cookie-only authentication", async () => {
  const fetcher = vi.fn().mockImplementation(async () => good({ authorized: true }));
  vi.stubGlobal("fetch", fetcher);
  await mobileApi.status();
  expect(fetcher.mock.calls[0][0]).toBe("/api/v1/status");
  expect(fetcher.mock.calls[0][1]).toMatchObject({ method: "GET", credentials: "same-origin", cache: "no-store", redirect: "error" });
  await mobileApi.history("session/id", { after_ordinal: 60 });
  expect(fetcher.mock.calls[1][0]).toBe("/api/v1/sessions/session%2Fid/messages?after_ordinal=60&limit=60");
  await mobileApi.send({ request_id: "req", kind: "session", target: "session/id", action: "send" }, "来信");
  expect(fetcher.mock.calls[2][0]).toBe("/api/v1/sessions/session%2Fid/mailbox");
  expect(fetcher.mock.calls[2][1]).toMatchObject({
    method: "POST", credentials: "same-origin", cache: "no-store",
    headers: { "Content-Type": "application/json" }, body: '{"request_id":"req","body":"来信"}',
  });
  await mobileApi.sendMessage({ request_id: "direct", kind: "session", target: "session/id", action: "message", delivery: "steer" }, "直接消息");
  expect(fetcher.mock.calls[3][0]).toBe("/api/v1/sessions/session%2Fid/terminal-message");
  expect(JSON.parse(fetcher.mock.calls[3][1].body)).toEqual({ request_id: "direct", body: "直接消息", delivery: "steer" });
  await mobileApi.pair("ABCD", "手机");
  expect(fetcher.mock.calls[4][0]).toBe("/api/v1/pair");
  expect(JSON.parse(fetcher.mock.calls[4][1].body)).toEqual({ code: "ABCD", name: "手机" });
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
