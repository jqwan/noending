import { act, cleanup, renderHook, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { clearIntent, useIntent } from "./intent";
import type { MobileApi } from "./contracts";

function client(key: string) {
  return { workspaceKey: key, sendMessage: vi.fn().mockRejectedValue(new Error("请求结果未知")),
    receipt: vi.fn().mockResolvedValue({ status: "completed", response: { ok: true } }) } as unknown as MobileApi;
}
const open = (api: MobileApi, chat: string) =>
  renderHook(() => useIntent(api, 0, true, () => {}, () => {}, chat));
beforeEach(() => { localStorage.clear(); });
afterEach(() => { cleanup(); localStorage.clear(); });

it("does not mix two simultaneous replies at one origin or store either body, and restores only the original receipt", async () => {
  const api = client("alpha.grant");
  const a = open(api, "A"), b = open(api, "B");
  await act(async () => {
    a.result.current.start("A", "message", "private A");
    b.result.current.start("B", "message", "private B");
  });
  expect(localStorage.length).toBe(2);
  expect(JSON.stringify(localStorage)).not.toContain("private");
  const id = b.result.current.record!.request_id;
  expect(id).not.toBe(a.result.current.record!.request_id);
  a.unmount(); b.unmount();
  const reopened = open(api, "B");
  await waitFor(() => expect(reopened.result.current.completed?.target).toBe("B"));
  expect(api.receipt).toHaveBeenCalledWith(id);
  expect(api.sendMessage).toHaveBeenCalledTimes(2);
  expect(localStorage.length).toBe(1);
  expect(JSON.stringify(localStorage)).not.toContain(id);
  const next = client("alpha.new");
  const c = open(next, "A");
  await act(async () => { c.result.current.start("A", "message", "new"); });
  clearIntent("alpha.grant");
  expect(localStorage.length).toBe(1);
  expect(JSON.stringify(localStorage)).toContain(c.result.current.record!.request_id);
});

it("reconciles a previous workspace-wide handle only in its own session without reposting it", async () => {
  const api = client("alpha.old");
  localStorage.setItem("noending.mobile.pending.v1.alpha.old",
    JSON.stringify({ request_id: "request", kind: "session", target: "B", action: "message", delivery: "queue" }));
  open(api, "A");
  expect(api.receipt).not.toHaveBeenCalled();
  const b = open(api, "B");
  await waitFor(() => expect(b.result.current.completed?.target).toBe("B"));
  expect(api.receipt).toHaveBeenCalledWith("request");
  expect(api.sendMessage).not.toHaveBeenCalled();
  expect(localStorage.length).toBe(0);
});
