import { deferred } from "../test/deferred";
import { act, cleanup, renderHook } from "@testing-library/react";
import { afterEach, expect, it } from "vitest";
import { createReadResource } from "./readResource";

afterEach(cleanup);

it("restores the last snapshot on remount, keeps it after a failed refresh, and isolates object identities", async () => {
  const fresh = deferred<string>();
  let read = async (id: string) => `${id} initial`;
  const resource = createReadResource(id => read(id));
  await resource.ensure("a");
  const first = renderHook(() => resource.useValue("a"));
  expect(first.result.current).toBe("a initial");
  first.unmount();
  read = () => fresh.promise;
  const request = resource.refresh("a");
  const next = renderHook(({ id }) => resource.useValue(id), { initialProps: { id: "a" } });
  expect(next.result.current).toBe("a initial");
  next.rerender({ id: "b" });
  expect(next.result.current).toBeUndefined();
  next.rerender({ id: "a" });
  await act(async () => { fresh.resolve("updated"); await request; });
  expect(next.result.current).toBe("updated");
  read = async () => { throw new Error("unavailable"); };
  await expect(resource.refresh("a")).rejects.toThrow("unavailable");
  expect(next.result.current).toBe("updated");
});

it("ignores superseded reads and cannot resurrect an invalidated object", async () => {
  const old = deferred<string>(), latest = deferred<string>(), removed = deferred<string>();
  const reads = [old, latest, removed];
  const resource = createReadResource(() => reads.shift()!.promise);
  const first = resource.refresh("a");
  const second = resource.refresh("a");
  latest.resolve("latest"); await second;
  old.resolve("stale"); await first;
  expect(resource.get("a")).toBe("latest");
  const final = resource.refresh("a");
  resource.clear("a");
  removed.resolve("deleted"); await final;
  expect(resource.get("a")).toBeUndefined();
});

it("coalesces background checks while an explicit refresh supersedes an older read", async () => {
  const old = deferred<string>(), latest = deferred<string>();
  const reads = [old, latest];
  const resource = createReadResource(() => reads.shift()!.promise);
  const first = resource.revalidate("a");
  expect(resource.revalidate("a")).toBe(first);
  const fresh = resource.refresh("a");
  latest.resolve("current"); await fresh;
  old.resolve("outdated"); await first;
  expect(resource.get("a")).toBe("current");
});

it("coalesces changes during a read and skips an outdated snapshot or failure", async () => {
  const delayed = deferred<string>(), next = deferred<string>(), last = deferred<string>();
  const reads = [delayed, next, last];
  const resource = createReadResource(() => reads.shift()!.promise);
  resource.set("tasks", "original");
  const result = resource.revalidate("tasks");
  await Promise.resolve();
  expect(resource.revalidate("tasks", true)).toBe(result);
  expect(resource.revalidate("tasks", true)).toBe(result);
  delayed.resolve("stale");
  await Promise.resolve();
  expect(resource.get("tasks")).toBe("original");
  expect(reads).toHaveLength(1);
  resource.revalidate("tasks", true);
  next.reject(new Error("stale error"));
  last.resolve("current");
  expect(await result).toBe("current");
  expect(resource.get("tasks")).toBe("current");
});

it("shows progress during sustained changes and catches up without reopening a cleared key", async () => {
  const first = deferred<string>(), second = deferred<string>(), third = deferred<string>();
  const reads = [first, second, third];
  const resource = createReadResource(() => reads.shift()!.promise);
  const request = resource.revalidate("board");
  await Promise.resolve();
  resource.revalidate("board", true);
  first.resolve("outdated"); await Promise.resolve();
  expect(resource.get("board")).toBeUndefined();
  resource.revalidate("board", true);
  second.resolve("progress"); await Promise.resolve();
  expect(resource.get("board")).toBe("progress");
  expect(reads).toHaveLength(0);
  resource.clear("board");
  third.resolve("removed"); await request;
  expect(resource.get("board")).toBeUndefined();
});

it("surfaces persistent failures even while changes keep arriving", async () => {
  const first = deferred<string>(), second = deferred<string>();
  const reads = [first, second];
  const resource = createReadResource(() => reads.shift()!.promise);
  resource.set("board", "saved");
  const result = resource.revalidate("board");
  await Promise.resolve();
  resource.revalidate("board", true);
  first.reject(new Error("stale")); await Promise.resolve();
  resource.revalidate("board", true);
  second.reject(new Error("offline"));
  await expect(result).rejects.toThrow("offline");
  expect(resource.get("board")).toBe("saved");
});
