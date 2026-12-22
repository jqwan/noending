// Pi normally converts custom messages to user inputs. Only the current
// authenticated wake marker becomes a system event, never a user message.
let inbox;
let active;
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
  inbox?.destroy();
  active = undefined;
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
pi.on("session_shutdown", () => { inbox?.destroy(); active=undefined; });
