// @vitest-environment node
import { EventEmitter } from "node:events";
import { PassThrough } from "node:stream";
import { resolve } from "node:path";
import { expect, test, vi } from "vitest";
import { spawn } from "node:child_process";
import { readFile } from "node:fs/promises";
import { apply } from "./session-bridge.mjs";

vi.mock("node:fs/promises", () => ({ readFile: vi.fn() }));
vi.mock("node:child_process", () => ({ spawn: vi.fn() }));

test("DSH renders the separate mail hint only on the query that received it", async () => {
  readFile.mockResolvedValue(JSON.stringify({ executable: resolve("fixture-ne"), home: resolve("fixture-home") }));
  const notice = "【来信提醒】查收未读来信";
  const data = { name: "团队", mailbox_hint: true };
  const calls = [];
  spawn.mockImplementation(() => {
    const child = new EventEmitter();
    child.stdout = new PassThrough();
    child.stdin = new PassThrough();
    child.stdin.on("finish", () => child.emit("close"));
    child.stdin.on("data", bytes => {
      const { id, method, params } = JSON.parse(bytes.toString());
      if (!id) return;
      let result = {};
      if (method === "tools/list") {
        result.tools = [{ name: "team_show", inputSchema: { type: "object" } }];
      } else if (method === "tools/call") {
        calls.push(params._meta.sessionId);
        result.structuredContent = { ok: true, data };
        result.content = [{ type: "text", text: JSON.stringify(result.structuredContent) }];
        if (calls.length === 1) result.content.push({ type: "text", text: notice });
      }
      child.stdout.write(JSON.stringify({ id, result }) + "\n");
    });
    return child;
  });
  const register = vi.fn();
  await apply({ tools: { register } });
  const [[tool]] = register.mock.calls;
  async function query() {
    const value = await tool.execute({}, { agent: { session: { id: "fixture" } } });
    return JSON.parse(tool.output.render({}, value)[0].text);
  }
  expect(await query()).toEqual({ ...data, noending_mail_notice: notice });
  expect(await query()).toEqual(data);
  expect(calls).toEqual(["fixture", "fixture"]);
});
