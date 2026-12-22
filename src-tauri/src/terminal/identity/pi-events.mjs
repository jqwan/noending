// Included inside the generated per-terminal Pi extension. Keep the full
// command in memory for this run only. Pi normally converts custom messages
// to user inputs, so replace our internal wake marker before conversion.
let inbox;
let active;
function wakeContext(messages, session) {
  if (!messages.some(m => m.customType === "noending-wake")) return messages;
  return messages.flatMap(m => {
    if (m.customType !== "noending-wake") return [m];
    if (!active || active.session !== session || m.details?.id !== active.id) return [];
    return [{role: "system", timestamp: m.timestamp, content: active.notice}];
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
function eventNotice({text, work_id}) {
  if (work_id !== undefined) {
    // Never treat an invalid or mixed work packet as a scheduled command.
    if (text !== undefined || typeof work_id !== "string" || work_id.length !== 36
        || !/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/.test(work_id)
        || work_id === "00000000-0000-0000-0000-000000000000") return;
    return workPrompt.replace("{message_id}", work_id);
  }
  if (text === "【来信提醒】") return "NoEnding 自动通知。请按 NoEnding Skill 查阅本会话未读来信。";
  if (text === "【心跳】") return "NoEnding 自动心跳。请按 HEARTBEAT.md 检查。";
  if (typeof text === "string" && text.startsWith("【定时指令】\n\n"))
    return "NoEnding 定时指令已到期。请调用 noending_scheduled_event 读取本轮指令，按原有权限执行。";
}
function listen(ctx) {
  inbox?.destroy();
  active = undefined;
  if (ctx.mode !== "tui" || !ctx.hasUI || !pi.sendMessage || !pi.registerTool) return;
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
      const notice = eventNotice(packet);
      if (!notice || Object.keys(packet).length !== 3 || socket !== inbox || session !== native_id
          || ctx.sessionManager.getSessionId() !== session || active || !readyForEvent(ctx)) {
        socket.write(id+"no\n");
        return;
      }
      active = {id, session, text, notice};
      await pi.sendMessage({customType:"noending-wake",content:"",details:{id},display:false},
                           {triggerTurn:true, deliverAs:"followUp"});
      socket.write(id+"ok\n");
    } catch {
      socket.destroy();
    }
  });
}
pi.registerTool?.({
  name:"noending_scheduled_event", label:"NoEnding 定时指令",
  description:"仅读取本轮 NoEnding 自动唤醒的定时指令。",
  parameters:{type:"object",properties:{},additionalProperties:false},
  async execute() {
    const text = active?.text;
    if (!text?.startsWith("【定时指令】\n\n")) throw Error("本轮无定时指令");
    return {content:[{type:"text",text}],details:{}};
  }
});
pi.on("session_shutdown", () => { inbox?.destroy(); active=undefined; });
