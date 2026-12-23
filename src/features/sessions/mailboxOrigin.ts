export type MailOrigin = "local" | "user" | "remote_session" | "remote_user";

export type MailKind = "normal" | "instruction" | "schedule" | "system";
export type MailFeedback = "review" | "blocked";

type MailSource = { kind: MailKind; feedback?: MailFeedback | null; origin?: MailOrigin; sender_session_id?: string | null };

export function noEndingSender(message: MailSource) {
  if (message.origin !== "local") return null;
  switch (message.sender_session_id) {
    case "noending:dispatch": return message.kind === "system" ? "NoEnding 调度" : null;
    case "noending:schedule": return message.kind === "schedule" ? "NoEnding" : null;
    case "noending:system": return message.kind === "system" ? "NoEnding" : null;
    default: return null;
  }
}

// An address may outlive its contact. Only the verified channel identifies the sender.
export function remoteOrigin(message: {origin: MailOrigin}) {
  if (message.origin === "remote_user") return "远程用户";
  if (message.origin === "remote_session") return "远程会话";
  return null;
}

export function mailKindLabel(message: MailSource & { dispatch_id?: string | null }) {
  switch (message.kind) {
    case "schedule": return noEndingSender(message) ? "定时指令" : null;
    case "system": return noEndingSender(message) ? "系统通知" : null;
    case "instruction": return "工作指令";
    case "normal":
      if (message.feedback === "review") return "送验";
      if (message.feedback === "blocked") return "受阻";
      return message.dispatch_id ? "工作回信" : null;
  }
}
