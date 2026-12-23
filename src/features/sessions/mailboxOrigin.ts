export type MailFeedback = "review" | "blocked";

type Letter = {
  sender_session_id: string;
  feedback?: MailFeedback | null;
  reply_to?: string | null;
  dispatch_id?: string | null;
  reply_required: boolean;
  replied: boolean;
  read_at: string | null;
};

export function noEndingSender(message: Letter) {
  return message.sender_session_id === "system" ? "NoEnding" : null;
}

export function remoteOrigin(message: Letter) {
  return message.sender_session_id?.startsWith("peer:") ? "远程会话" : null;
}

export function feedbackLabel(feedback?: MailFeedback | null) {
  if (feedback === "review") return "送验";
  if (feedback === "blocked") return "受阻";
  return null;
}

export function mailLabel(message: Letter) {
  if (message.reply_to) return feedbackLabel(message.feedback) ?? "回复";
  if (message.dispatch_id) return "任务派工";
  return null;
}

export function mailState(message: Letter) {
  if (message.replied) return "已回复";
  if (!message.read_at) return "未读";
  return message.reply_required ? "待回复" : "已读";
}
