// Pi normally converts custom messages to user inputs. Only the current
// authenticated wake marker becomes a system event, never a user message.
let inbox;
let active;
let running;
let turnId = "0";
let prompts = 0;
// One native agent run, including its tool calls, owns this signal. Comparing
// the signal and the random run ID also guards extension reload and retries.
function canInterrupt(ctx) {
  try {
    return !!running && !running.interrupted && !prompts && !!running.signal
      && running.signal === ctx.signal && ctx.signal.aborted === false
      && typeof ctx.abort === "function" && ctx.isIdle() === false
      // Pi's native abort returns queued prompts to the editor. Leave a
      // nonempty native queue with its owner in the original terminal.
      && ctx.hasPendingMessages() === false
      && running.session === ctx.sessionManager.getSessionId();
  } catch { return false; }
}
function usage(ctx) {
  let context;
  try { context = ctx.getContextUsage?.(); } catch {}
  return {model:ctx.model?.id, provider:ctx.model?.provider, effort:ctx.thinkingLevel,
    context_tokens:context?.tokens, context_window:context?.contextWindow};
}
// One short-lived connection per frame. Never wait on the listener in a
// Pi callback or keep the process alive for a desktop update.
function sendFrame(frame) {
  const packet = JSON.stringify({
    token: connection.token, terminal_id: connection.terminal_id, ...frame
  });
  if (Buffer.byteLength(packet) > 126 * 1024) return;
  let socket;
  try { socket = net.createConnection({host: connection.host, port: connection.port}); }
  catch { return; }
  socket.unref();
  socket.setTimeout(400, () => socket.destroy());
  socket.on("error", () => socket.destroy());
  socket.on("connect", () => socket.end(packet+"\n"));
  return socket;
}
// Transient desktop previews are never history, notifications or prompt input.
function chat(ctx, update) {
  if (!running || !inbox || inbox.destroyed || prompts
      || running.session !== ctx.sessionManager.getSessionId()) return;
  sendFrame({
    event:{native_id:running.session,source:"pi_chat"},
    chat:{turn:turnId, sequence:++running.sequence, abortable:canInterrupt(ctx), ...update}
  });
}

// Selections can change while idle. Unlike chat frames they have no turn
// sequence, so wait for the previous connection to close and keep only the
// latest pending choice. Snapshot the identity and both IDs together.
let selectionSocket, pendingSelection;
function sendSelection(frame) {
  if (selectionSocket) {
    pendingSelection = frame;
    return;
  }
  const socket = sendFrame(frame);
  if (!socket) return;
  selectionSocket = socket;
  socket.once("close", () => {
    if (selectionSocket !== socket) return;
    selectionSocket = undefined;
    const next = pendingSelection;
    pendingSelection = undefined;
    if (next) sendSelection(next);
  });
  socket.resume(); // Drain any acknowledgement.
}
function resetSelection() {
  selectionSocket?.destroy();
  selectionSocket = pendingSelection = undefined;
}
pi.on("model_select", (event, ctx) => {
  const model = event.model?.id;
  const provider = event.model?.provider;
  if (![model, provider].every(id => typeof id === "string" && id && !/[\s\p{Cc}<>]/u.test(id))) return;
  let native_id;
  try { native_id = ctx.sessionManager.getSessionId(); } catch { return; }
  if (typeof native_id !== "string" || !native_id || Buffer.byteLength(native_id) > 256 || /\p{Cc}/u.test(native_id)) return;
  sendSelection({event:{native_id,source:"model_select"}, selection:{model,provider}});
});
function preview(event, ctx, final) {
  if (!running || event.message?.role !== "assistant" || !Array.isArray(event.message.content)) return;
  if (!final && (event.assistantMessageEvent?.type !== "text_delta" || Date.now() - running.last < 120)) return;
  running.last = Date.now();
  const text = event.message.content.filter(p => p.type === "text" && typeof p.text === "string")
    .map(p => p.text).join("\n");
  if (!text && !running.previewed) return;
  const fits = text.length <= 32768 && Buffer.byteLength(text) <= 32768;
  if (!fits && !running.previewed) return;
  running.previewed = fits && !!text;
  chat(ctx, {kind:"preview", text:fits ? text : ""});
}
pi.on("message_update", (event, ctx) => preview(event, ctx, false));
pi.on("message_end", (event, ctx) => preview(event, ctx, true));
// Classify only direct commands. Never send or retain tool arguments/output.
function testLabel(command) {
  if (typeof command !== "string" || command.length > 4096 || /[^a-zA-Z0-9 /_.=:-]/.test(command)
    || /(?:^| )(?:-h|--(?:help|version|list|no-run|dry-run|collect-only|watch))(?: |$)/.test(command)) return;
  const direct = command.trim().replace(/ +/g, " ");
  const simple = direct.match(/^(cargo (?:test|check)|(?:pnpm|npm|yarn|go|swift) test|node --test|pytest)(?: |$)/);
  if (simple) return simple[1];
  if (/^python3? -m pytest(?: |$)/.test(direct)) return "pytest";
  return direct.match(/^(?:pnpm exec |npx )?(vitest run|tsc --noEmit)(?: |$)/)?.[1];
}
pi.on("tool_execution_start", (event, ctx) => {
  if (running && event.toolName === "bash" && event.toolCallId) {
    const name = testLabel(event.args?.command);
    if (name) {
      running.checks ??= new Map();
      if (running.checks.size < 32) running.checks.set(event.toolCallId, name);
    }
  }
  chat(ctx, {kind:"tool", name:event.toolName, phase:"start"});
});
pi.on("tool_execution_end", (event, ctx) => {
  const check = running?.checks?.get(event.toolCallId);
  running?.checks?.delete(event.toolCallId);
  chat(ctx, {kind:"tool", name:event.toolName, phase:event.isError ? "failed" : "end",
    check:typeof event.isError === "boolean" ? check : undefined});
});
pi.on("turn_end", (event, ctx) => {
  // ctx.model can already be the next selection. The native assistant
  // message identifies which provider actually served this turn.
  const runtime = usage(ctx);
  if (event.message?.role === "assistant" && event.message.model && event.message.provider) {
    runtime.model = event.message.model;
    runtime.provider = event.message.provider;
  }
  chat(ctx, {kind:"committed", runtime});
  if (running) { running.last = 0; running.previewed = false; }
});
pi.on("session_compact", (_event, ctx) => chat(ctx, {kind:"compacted", runtime:usage(ctx)}));
function wakeContext(messages, session) {
  if (!messages.some(m => m.customType === "noending-wake")) return messages;
  return messages.flatMap(m => {
    if (m.customType !== "noending-wake") return [m];
    if (!active || active.session !== session || m.details?.id !== active.id) return [];
    return [{role: "system", timestamp: m.timestamp, content: wake}];
  });
}
function readyForEvent(ctx) {
  try {
    return ctx.mode === "tui" && ctx.hasUI === true && ctx.isIdle() === true
      && ctx.hasPendingMessages() === false && ctx.ui.getEditorText() === ""
      && !!ctx.model && ctx.modelRegistry.hasConfiguredAuth(ctx.model) === true;
  } catch {
    // Unsupported versions can still report identity but cannot prove readiness.
    return false;
  }
}
function listen(ctx) {
  resetSelection();
  inbox?.destroy();
  active = undefined;
  running = undefined;
  prompts = 0;
  if (ctx.mode !== "tui" || !ctx.hasUI || typeof pi.sendMessage !== "function") return;
  const native_id = ctx.sessionManager.getSessionId();
  if (!native_id) return;
  const socket = net.createConnection({host: connection.host, port: connection.port});
  inbox = socket;
  socket.unref();
  socket.on("error", () => socket.destroy());
  socket.on("connect", () => socket.write(JSON.stringify({
    token: connection.token, terminal_id: connection.terminal_id,
    event: {native_id, source: "pi_inbox"}
  }) + "\n"));
  socket.setEncoding("utf8");
  let pending = "";
  socket.on("data", async chunk => {
    pending += chunk;
    if (!pending.endsWith("\n")) return;
    try {
      const packet = JSON.parse(pending);
      pending = "";
      const {id, session, text} = packet;
      if (typeof id !== "string" || !/^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/.test(id)) {
        socket.destroy();
        return;
      }
      if (Object.hasOwn(packet, "interrupt")) {
        if (Object.keys(packet).length !== 3 || socket !== inbox || session !== native_id
            || packet.interrupt !== turnId || !canInterrupt(ctx)) {
          socket.write(id+"no\n");
          return;
        }
        // No await between validating the actual active signal and abort().
        running.interrupted = true;
        ctx.abort();
        socket.write(id+"ok\n");
        return;
      }
      if (text !== wake || Object.keys(packet).length !== 3 || socket !== inbox || session !== native_id
          || ctx.sessionManager.getSessionId() !== session || active || !readyForEvent(ctx)) {
        socket.write(id+"no\n");
        return;
      }
      active = {id, session};
      await pi.sendMessage({customType:"noending-wake",content:"",details:{id},display:false},
                           {triggerTurn:true, deliverAs:"followUp"});
      socket.write(id+"ok\n");
    } catch {
      socket.destroy();
    }
  });
}
pi.on("session_shutdown", () => { resetSelection(); inbox?.destroy(); active=running=undefined; });
