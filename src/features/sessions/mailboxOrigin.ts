export type MailOrigin = "local" | "user" | "remote_session" | "remote_user";

export function dispatchNoticeLabel(message: { origin: MailOrigin; sender_session_id: string | null }) {
  return message.origin === "local" && message.sender_session_id === "noending:dispatch" ? "NoEnding 调度" : null;
}

// An address may outlive its contact. Only the verified channel identifies the sender.
export function remoteOrigin(message: {origin: MailOrigin}) {
  if (message.origin === "remote_user") return "远程用户";
  if (message.origin === "remote_session") return "远程会话";
  return null;
}

export type MailKind = "normal" | "instruction" | "review" | "blocked";

export function mailKindLabel(message: { kind: MailKind; dispatch_id?: string | null }) {
  switch (message.kind) {
    case "instruction": return "工作指令";
    case "review": return "送验";
    case "blocked": return "受阻";
    case "normal": return message.dispatch_id ? "工作回信" : null;
  }
}
