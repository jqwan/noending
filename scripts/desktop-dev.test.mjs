// @vitest-environment node
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { join } from "node:path";
import { developmentImage, reloader } from "./desktop-dev.mjs";

it("keeps the macOS connector's debug executable path across isolated rebuilds", () => {
  const staging = join("target", "debug", "noending-dev-QA");
  expect(developmentImage(staging, "noending", "darwin")).toBe(join(staging, "debug", "noending"));
  expect(developmentImage(staging, "noending.exe", "win32")).toBe(join(staging, "noending.exe"));
});

beforeEach(() => {
  for (const method of ["log", "warn", "error"]) vi.spyOn(console, method).mockImplementation(() => {});
});
afterEach(() => vi.restoreAllMocks());

function desktop() {
  const owner = { state: "stopped", home: "isolated" };
  const opened = [];
  const discarded = [];
  const ops = {
    build: async () => ({ id: "a" }),
    status: async () => ({ ...owner }),
    open: async ({ id }) => {
      opened.push(id);
      const pid = opened.length;
      Object.assign(owner, { pid, state: "running", instance_id: String(pid), build_id: id });
      return { child: { pid }, image: id };
    },
    discard: async image => discarded.push(image),
    delay: async () => {},
  };
  return { owner, ops, opened, discarded, reload: reloader(ops) };
}

it("keeps the owner on a failed build and switches after a CLI restart only when idle and ready", async () => {
  const { owner, ops, opened, discarded, reload } = desktop();
  await reload();
  ops.build = async () => { throw new Error("compile failed"); };
  await reload();
  expect(console.error).toHaveBeenCalledWith("[dev]", "compile failed");
  Object.assign(owner, { pid: 42, instance_id: "restarted", terminals: 1, busy_reason: "occupied" });
  ops.build = async () => ({ id: "b" });
  let waited = false;
  ops.delay = async () => {
    expect(discarded).toEqual([]);
    if (owner.busy_reason) {
      waited = true;
      expect(opened).toEqual(["a"]);
      Object.assign(owner, { terminals: 1, busy_reason: null });
    }
  };
  await reload();
  expect(waited).toBe(true);
  expect(opened).toEqual(["a", "b"]);
  expect(discarded).toEqual(["a"]);
});

it("coalesces edits during a build and never reopens a stopped or replaced service on save", async () => {
  const { owner, ops, opened, reload } = desktop();
  await reload();
  ops.build = async () => {
    ops.build = async () => ({ id: "latest" });
    await reload();
    return { id: "superseded" };
  };
  await reload();
  await reload();
  expect(opened).toEqual(["a", "latest"]);
  ops.build = async () => ({ id: "new" });
  owner.build_id = "release";
  await reload();
  owner.state = "stopped";
  await reload();
  expect(opened).toEqual(["a", "latest"]);
});

it("cancels a pending initial handoff when the busy owner is replaced during another save", async () => {
  const { owner, ops, opened, reload } = desktop();
  Object.assign(owner, { state: "running", instance_id: "first", build_id: "old", terminals: 1 });
  ops.delay = async () => {
    Object.assign(owner, { instance_id: "second", terminals: 0 });
    await reload();
  };
  await reload();
  expect(opened).toEqual([]);
  expect(console.error).toHaveBeenCalledWith("[dev]", expect.stringContaining("已取消"));
});
