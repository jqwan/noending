export type MailFeedback = "review" | "blocked";

type Letter = {
  sender_session_id: string;
  reply_to?: string | null;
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
  if (feedback === "blocked") return "求助";
  return null;
}

export function mailLabel(message: Letter) {
  return message.reply_to ? "回复" : null;
}

export function mailState(message: Letter) {
  if (message.replied) return "已回复";
  if (!message.read_at) return "未读";
  if (!message.reply_required) return "已读";
  return "待回复";
}
