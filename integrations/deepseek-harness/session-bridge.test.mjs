// @vitest-environment node
import { EventEmitter } from "node:events";
import { PassThrough } from "node:stream";
import { resolve } from "node:path";
import { expect, test, vi } from "vitest";
import { spawn } from "node:child_process";
import { readFile } from "node:fs/promises";
import { readFileSync } from "node:fs";
import { apply } from "./session-bridge.mjs";

vi.mock("node:fs/promises", () => ({ readFile: vi.fn() }));
vi.mock("node:child_process", () => ({ spawn: vi.fn() }));

function mockConnector(tools, data, instructions) {
  readFile.mockResolvedValue(JSON.stringify({ executable: resolve("fixture-ne"), home: resolve("fixture-home") }));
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
      if (method === "initialize") result.instructions = instructions;
      if (method === "tools/list") {
        result.tools = tools;
      } else if (method === "tools/call") {
        calls.push(params);
        result.structuredContent = { ok: true, data };
        result.content = [{ type: "text", text: JSON.stringify(result.structuredContent) }];
        if (params.name === "workspace_read" && calls.length === 1) result.content.push({ type: "text", text: notice });
      }
      child.stdout.write(JSON.stringify({ id, result }) + "\n");
    });
    return child;
  });
  return calls;
}

// Use the same signal as the Rust connector to catch a stale bridge prefix.
const source = readFileSync(new URL("../../src-tauri/src/terminal/notifications.rs", import.meta.url), "utf8");
const notice = JSON.parse(source.match(/const MAIL_CONTEXT: &str = (".*?");/)[1]);
test("DSH renders the separate mail hint only on the query that received it", async () => {
  const data = { name: "项目", mailbox_hint: true };
  const calls = mockConnector([{ name: "workspace_read", inputSchema: { type: "object" } }], data);
  const register = vi.fn();
  await apply({ tools: { register } });
  const [[tool]] = register.mock.calls;
  async function query() {
    const value = await tool.execute({}, { agent: { session: { id: "fixture" } } });
    return JSON.parse(tool.output.render({}, value)[0].text);
  }
  expect(await query()).toEqual({ ...data, noending_mail_notice: expect.stringContaining("noending_mailbox_receive") });
  expect(await query()).toEqual(data);
  expect(calls.map(c => c._meta.sessionId)).toEqual(["fixture", "fixture"]);
});

test.each(["mailbox_list","mailbox_read"])("DSH uses the host identity for %s without an extra lookup", async name => {
  const calls = mockConnector([{
    name,
    inputSchema: { properties: { session: { type: "string" } }, required: [] },
  }], { session_id: "verified" });
  const register = vi.fn();
  await apply({ tools: { register } });
  const [[tool]] = register.mock.calls;
  expect(tool.parameters.properties).not.toHaveProperty("session");
  const args = name === "mailbox_list" ? {} : { message_id: "letter" };
  await tool.execute(args, { agent: { session: { id: "host" } } });
  expect(calls.map(c => c.name)).toEqual([name]);
  expect(calls.at(-1).arguments).toEqual(args);
  expect(calls.at(-1)._meta.sessionId).toBe("host");
});


test("DSH forwards only the host session and preserves the mailbox receive request ID", async () => {
  const calls = mockConnector([{ name: "mailbox_receive", inputSchema: { type: "object" } }], { items: [], more: false });
  const register = vi.fn();
  await apply({ tools: { register } });
  const [[tool]] = register.mock.calls;
  expect(tool.name).toBe("noending_mailbox_receive");
  const input = { request_id: "wake-1" };
  await expect(tool.execute(input, {})).rejects.toThrow("session ID");
  expect(calls).toHaveLength(0);
  await expect(tool.execute(input, { agent: { session: { id: "host" } } })).resolves.toEqual({ items: [], more: false });
  expect(calls).toEqual([{ name: "mailbox_receive", arguments: input, _meta: { sessionId: "host" } }]);
});

test("DSH exposes the server guidance once using its own registered tool names", async () => {
  mockConnector(["workspace_tools", "mailbox_receive"].map(name => ({
    name, inputSchema: { type: "object" }, description: "description",
  })), {}, '📩 mailbox_receive, workspace_tools {"guide":"tasks"}');
  const register = vi.fn();
  await apply({ tools: { register } });
  const [[catalog], [receive]] = register.mock.calls;
  expect(catalog.description).toContain('noending_mailbox_receive, noending_workspace_tools {"guide":"tasks"}');
  expect(receive.description).toBe("description");
});
