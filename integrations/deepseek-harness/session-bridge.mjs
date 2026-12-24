import { spawn } from "node:child_process";
import { isAbsolute } from "node:path";
import { createInterface } from "node:readline";

import { readFile } from "node:fs/promises";
const CALL_TIMEOUT_MS = 20000;

export const name = "noending-session-bridge";
export const inject = ["tools"];

export async function apply(ctx) {
  const { executable, home } = JSON.parse(await readFile(
    new URL("./noending-connector.json", import.meta.url), "utf8",
  ));
  if (typeof executable !== "string" || typeof home !== "string"
      || !isAbsolute(executable) || !isAbsolute(home)) {
    throw new Error("NoEnding requires absolute executable and Home paths");
  }

  // Use the exact schemas offered by this installed NoEnding version.
  const { catalog, instructions } = await withConnector(executable, home, AbortSignal.timeout(CALL_TIMEOUT_MS),
    async (request, instructions) => ({ catalog: await request("tools/list", {}), instructions }));
  // This host registers individual tools, not the MCP server instructions.
  // Keep the short entry points on discovery alone, using the registered names.
  const guidance = instructions?.replace(/\b(mailbox_receive|workspace_tools)\b/g, "noending_$1");
  for (const tool of catalog.tools) {
    const ownMailbox = ["mailbox_list", "mailbox_read"].includes(tool.name);
    const parameters = structuredClone(tool.inputSchema);
    if (ownMailbox) {
      delete parameters.properties.session;
      parameters.required = (parameters.required ?? []).filter(field => field !== "session");
    }
    ctx.tools.register({
      name: `noending_${tool.name}`,
      description: tool.name === "workspace_tools" && guidance
        ? [tool.description, guidance].filter(Boolean).join("\n") : tool.description,
      parameters,
      output: {
        schema: { type: "object" },
        render: (_args, value) => [{ type: "text", text: JSON.stringify(value) }],
      },
      async execute(args, execution) {
        const sessionId = execution.agent?.session?.id;
        if (typeof sessionId !== "string" || !sessionId || sessionId.length > 256) {
          throw new Error("DeepSeek Harness did not supply the calling session ID");
        }
        return withConnector(executable, home, execution.signal, async request => {
          async function call(name, input) {
            const reply = await request("tools/call", { name, arguments: input, _meta: { sessionId } });
            const result = reply.structuredContent;
            if (!result?.ok) throw new Error(result?.error?.message ?? "NoEnding rejected the call");
            // The first MCP block mirrors structuredContent. Only the
            // connector's separate notice can add a hint, never tool data.
            const notice = reply.content?.[1];
            if (notice?.type === "text" && notice.text?.startsWith("📩")) {
              const hint = notice.text.replace(/\bmailbox_receive\b/g, "noending_mailbox_receive");
              const data = result.data;
              return data && typeof data === "object" && !Array.isArray(data)
                ? { ...data, noending_mail_notice: hint }
                : { data, noending_mail_notice: hint };
            }
            return result.data;
          }
          return call(tool.name, args);
        });
      },
    });
  }
}

async function withConnector(executable, home, signal, operation) {
  const child = spawn(executable, ["--home", home, "mcp", "serve"], {
    env: { NOENDING_EXTERNAL_HOST: "dsh" },
    signal: signal ? AbortSignal.any([signal, AbortSignal.timeout(CALL_TIMEOUT_MS)]) : AbortSignal.timeout(CALL_TIMEOUT_MS),
    stdio: ["pipe", "pipe", "ignore"],
  });
  const output = createInterface({ input: child.stdout, crlfDelay: Infinity });
  const lines = output[Symbol.asyncIterator]();
  const exited = new Promise(resolve => child.once("close", resolve));
  const failed = new Promise(resolve => {
    child.once("error", resolve);
    child.stdin.once("error", resolve);
  });

  function send(message) {
    child.stdin.write(`${JSON.stringify({ jsonrpc: "2.0", ...message })}\n`);
  }

  async function response(id) {
    for (;;) {
      const line = await Promise.race([lines.next(), failed]);
      if (line instanceof Error) throw line;
      if (line.done) throw new Error("The NoEnding connector exited before responding");
      const reply = JSON.parse(line.value);
      if (reply.id !== id) continue;
      if (reply.error) throw new Error(reply.error.message);
      return reply.result;
    }
  }

  try {
    send({ id: 1, method: "initialize", params: {
      protocolVersion: "2025-11-25",
      clientInfo: { name: "NoEnding DeepSeek Harness bridge", version: "0.1.0" },
      capabilities: {},
    } });
    const initialized = await response(1);
    send({ method: "notifications/initialized" });
    let nextId = 2;
    return await operation(async (method, params) => {
      const id = nextId++;
      send({ id, method, params });
      return response(id);
    }, initialized?.instructions);
  } finally {
    output.close();
    child.stdin.end();
    await exited;
  }
}
