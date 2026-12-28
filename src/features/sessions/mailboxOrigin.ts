export type MailFeedback = "review" | "blocked";

export type MailFilter = "all" | "unread" | "ordinary" | "task" | "system";

const labels = {
  mail: null, reply: "回复", assignment: "派工", supplement: "追加", answer: "答复",
  help: "求助", submission: "送验", handoff: "交接", dispatch_alert: "派工异常",
  task_notice: "任务通知", notice: "系统通知", upgrade: "升级",
};
export type LetterType = keyof typeof labels;

type Letter = {
  type?: LetterType;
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
  return message.type ? labels[message.type] : message.reply_to ? "回复" : null;
}

export function mailState(message: Letter) {
  if (message.replied) return "已回复";
  if (!message.read_at) return "未读";
  if (!message.reply_required || (message.type && message.type !== "mail" && message.type !== "reply")) return "已读";
  return "待回复";
}

export function emptyMailbox(filter: MailFilter) {
  return { all: "暂无来信", unread: "暂无未读来信", ordinary: "暂无普通来信", task: "暂无任务来信", system: "暂无系统通知" }[filter];
}
