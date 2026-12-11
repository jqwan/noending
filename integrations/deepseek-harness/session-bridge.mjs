import { spawn } from "node:child_process";
import { isAbsolute } from "node:path";
import { createInterface } from "node:readline";

const HOST_LAUNCH_KEY = "DSH_NOENDING_LAUNCH_KEY";
const CALL_TIMEOUT_MS = 8000;

export const name = "noending-session-bridge";
export const inject = ["tools"];

export function apply(ctx) {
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

  const properties = {
    session: { type: "string", description: "NoEnding ID of the recipient session." },
    message_id: { type: "string" },
    message: { type: "string" },
    revision: { type: "integer" },
    request_id: { type: "string" },
    state: { type: "string", enum: ["unread", "read", "all"] },
    cursor: { type: "integer" },
    limit: { type: "integer" },
    id: { type: "string" },
    position_id: { type: "string" },
    members: { type: "array", items: { type: "string" }, description: "Agent IDs. An empty array leaves the position vacant." },
  };
  const tools = [
    { method: "session_identity", description: "Find the verified NoEnding ID of this session." },
    { method: "mailbox_list", description: "List this session's NoEnding mailbox. Reading does not mark messages read.", optional: ["state", "cursor", "limit"], ownMailbox: true },
    { method: "mailbox_read", description: "Read a message in this session's NoEnding mailbox.", required: ["message_id"], ownMailbox: true },
    { method: "mailbox_mark", description: "Mark one message in this session's mailbox, using the revision you read.", required: ["message_id", "revision", "state"], optional: ["request_id"], ownMailbox: true },
    { method: "mailbox_send", description: "Send a message to another NoEnding session. NoEnding supplies the verified sender.", required: ["session", "message"], optional: ["request_id"] },
    { method: "request_get", description: "Inspect a write receipt from this verified NoEnding session.", required: ["id"] },
    { method: "team_show", description: "Read workspace positions, appointments, responsibilities and collaboration rules." },
    { method: "team_delegations", description: "Find positions this verified session has been entrusted to fill and eligible agent IDs." },
    { method: "team_appoint", description: "Appoint members using a one-time delegation from the user.", required: ["position_id", "members"], optional: ["request_id"] },
    { method: "agent_self", description: "Read the public profile of the NoEnding agent bound to this session." },
  ];
  for (const tool of tools) {
    const required = tool.required ?? [];
    const parameters = Object.fromEntries([...required, ...(tool.optional ?? [])].map(key => [key, properties[key]]));
    if (tool.method === "mailbox_mark") parameters.state = { type: "string", enum: ["unread", "read"] };
    ctx.tools.register({
      name: `noending_${tool.method}`,
      description: tool.description,
      parameters: { type: "object", properties: parameters, required, additionalProperties: false },
      output: {
        schema: { type: "object" },
        render: (_args, value) => [{ type: "text", text: JSON.stringify(value) }],
      },
      async execute(args, execution) {
        const sessionId = execution.agent?.session?.id;
        if (typeof sessionId !== "string" || !sessionId || sessionId.length > 256) {
          throw new Error("DeepSeek Harness did not supply the calling session ID");
        }
        return callNoEnding(executable, home, key, sessionId, execution.signal, tool, args);
      },
    });
  }
}

async function callNoEnding(executable, home, key, sessionId, signal, tool, args) {
  const child = spawn(executable, ["--home", home, "mcp", "serve"], {
    env: { NOENDING_EXTERNAL_HOST: "dsh", NOENDING_DSH_LAUNCH_KEY: key },
    signal: AbortSignal.any([signal, AbortSignal.timeout(CALL_TIMEOUT_MS)]),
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
    async function call(name, arguments_) {
      const id = nextId++;
      send({ id, method: "tools/call", params: {
        name,
        arguments: arguments_,
        _meta: { sessionId },
      } });
      const envelope = (await response(id)).structuredContent;
      if (!envelope?.ok || typeof envelope.data !== "object" || envelope.data === null) {
        throw new Error(envelope?.error?.message ?? "NoEnding did not verify the calling session");
      }
      return envelope.data;
    }

    if (tool.ownMailbox) {
      const identity = await call("session_identity", {});
      if (typeof identity.session_id !== "string") {
        throw new Error("NoEnding did not return the verified session ID");
      }
      return await call(tool.method, { ...args, session: identity.session_id });
    }
    return await call(tool.method, args);
  } finally {
    output.close();
    child.stdin.end();
    await exited;
  }
}
