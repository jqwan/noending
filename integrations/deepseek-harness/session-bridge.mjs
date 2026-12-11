import { spawn } from "node:child_process";
import { isAbsolute } from "node:path";
import { createInterface } from "node:readline";

const HOST_LAUNCH_KEY = "DSH_NOENDING_LAUNCH_KEY";
const CALL_TIMEOUT_MS = 8000;

export const name = "noending-session-bridge";
export const inject = ["tools"];

export async function apply(ctx) {
  const key = process.env[HOST_LAUNCH_KEY];
  if (!key) return;
  const executable = process.env.DSH_NOENDING_EXECUTABLE;
  const home = process.env.DSH_NOENDING_HOME;
  delete process.env[HOST_LAUNCH_KEY];
  delete process.env.DSH_NOENDING_EXECUTABLE;
  delete process.env.DSH_NOENDING_HOME;
  if (typeof executable !== "string" || typeof home !== "string"
      || !isAbsolute(executable) || !isAbsolute(home)) {
    throw new Error("NoEnding requires absolute executable and Home paths");
  }

  // Use the exact schemas offered by this installed NoEnding version.
  const catalog = await withConnector(executable, home, key, AbortSignal.timeout(CALL_TIMEOUT_MS),
    request => request("tools/list", {}));
  for (const tool of catalog.tools) {
    const ownMailbox = ["mailbox_list", "mailbox_read", "mailbox_mark"].includes(tool.name);
    const parameters = structuredClone(tool.inputSchema);
    if (ownMailbox) {
      delete parameters.properties.session;
      parameters.required = (parameters.required ?? []).filter(field => field !== "session");
    }
    ctx.tools.register({
      name: `noending_${tool.name}`,
      description: tool.description,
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
        return withConnector(executable, home, key, execution.signal, async request => {
          async function call(name, input) {
            const reply = await request("tools/call", { name, arguments: input, _meta: { sessionId } });
            const result = reply.structuredContent;
            if (!result?.ok) throw new Error(result?.error?.message ?? "NoEnding rejected the call");
            return result.data;
          }
          if (ownMailbox) {
            const { session_id } = await call("session_identity", {});
            if (!session_id) throw new Error("NoEnding did not return the verified session ID");
            return call(tool.name, { ...args, session: session_id });
          }
          return call(tool.name, args);
        });
      },
    });
  }
}

async function withConnector(executable, home, key, signal, operation) {
  const child = spawn(executable, ["--home", home, "mcp", "serve"], {
    env: { NOENDING_EXTERNAL_HOST: "dsh", NOENDING_DSH_LAUNCH_KEY: key },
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
    await response(1);
    send({ method: "notifications/initialized" });
    let nextId = 2;
    return await operation(async (method, params) => {
      const id = nextId++;
      send({ id, method, params });
      return response(id);
    });
  } finally {
    output.close();
    child.stdin.end();
    await exited;
  }
}
