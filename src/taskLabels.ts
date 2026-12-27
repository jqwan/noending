export const taskStatus = { draft:"草稿", active:"进行中", paused:"已暂停", completed:"已完成", cancelled:"已取消" };
export const itemStatus = { pending:"待处理", active:"进行中", review:"待验收", completed:"已完成", cancelled:"已取消" };
export const priorityLabels = { low:"低", normal:"普通", high:"高", urgent:"紧急" };
export const deliveries = {queued:"排队中",sending:"发送中",delivered:"已投递",uncertain:"送达待核实",failed:"投递失败",revoked:"已撤销"};
export const feedback = {none:"未回复",replied:"已回复",ended:"已结束",superseded:"已失效"};

export function peerAddress(id: string) {
  const parts = /^peer:([^:]+):([^:]+)$/.exec(id);
  return parts ? { peer: parts[1], id: parts[2] } : undefined;
}

// Read-only task projections use the originating workspace's peer IDs.
export function dispatchTarget(address: string) {
  const ref = peerAddress(address);
  return ref ? "远程设备 " + ref.peer.slice(0, 8) + " · 会话 " + ref.id.slice(0, 8) : "会话 " + address.slice(0, 8);
}

export type TaskItem = {
  id: string; title: string; status?: keyof typeof itemStatus;
  issue?: string;
  blocked?: boolean; resumed_after_help?: boolean; self_completed: boolean;
};

export function itemCompletion(item: TaskItem) {
  if (item.status === "completed" && item.self_completed) return "负责人自办";
}

export type DispatchState = {
  launch_model?: string;
  target_session_id: string | null;
  accepted_at?: string | null;
  automatic?: boolean;
  attempt?: 1 | 2;
  issue?: string;
  delivery: keyof typeof deliveries;
  feedback: keyof typeof feedback;
  active: boolean;
  approved?: boolean | null;
  stop_verified?: boolean;
  verified_stop?: string;
};

export function stopVerified(d: DispatchState) {
  return d.stop_verified === true;
}

export function needsStopCheck(d: DispatchState) {
  return !d.active && d.delivery === "delivered" && !stopVerified(d);
}

function awaitingReply(d: DispatchState) {
  return d.active && d.feedback === "none" && !stopVerified(d)
    && d.delivery !== "failed" && d.delivery !== "revoked";
}

// Shared views never receive the private reply history.
function resumedAfterHelp(d: DispatchState, item?: TaskItem) {
  return d.active && d.feedback === "replied" && !!item?.resumed_after_help;
}

export function dispatchIssue(d: DispatchState, item?: TaskItem) {
  // A failed attempt may carry the only explanation for the failure.
  if (awaitingReply(d) || resumedAfterHelp(d, item) || (d.delivery === "failed" && d.feedback === "none")) return d.issue?.trim();
}

export function waitingForRuntime(d: DispatchState) {
  return d.automatic && d.active && d.delivery === "queued" && !d.target_session_id && !d.accepted_at
    && ["模型限流", "模型服务认证失败", "模型服务连接异常"].includes(d.issue ?? "");
}

export function dispatchStatus(d: DispatchState) {
  if (d.approved != null) return d.approved ? "验收通过" : "退回修改";
  const pending = awaitingReply(d);
  const assigning = pending && !d.target_session_id && d.delivery !== "uncertain";
  const parts = [waitingForRuntime(d) ? "等待恢复" : assigning ? "自动分配中" : deliveries[d.delivery]];
  if (d.feedback !== "none") parts.push(feedback[d.feedback]);
  else if (pending && !assigning && d.accepted_at) parts.push("已接单");
  else if (!assigning && d.delivery === "delivered") {
    parts.push(pending && d.accepted_at === null ? "待接单" : feedback.none);
  }
  if (needsStopCheck(d)) parts.push("须核实原执行已停止");
  else if (stopVerified(d)) parts.push("已核实停止");
  if (d.automatic && !assigning) parts.push("自动派工");
  if (d.attempt) parts.push(`第 ${d.attempt} 次尝试`);
  return parts.join(" · ");
}

// Keep the decision or next action visible. Transport detail stays in the record.
export function roundStatus(d: DispatchState, item: TaskItem) {
  if (requiresCheck(d)) return "待核实";
  if (d.approved != null) return d.approved ? "验收通过" : "退回修改";
  if (d.delivery === "failed" || d.delivery === "revoked") return deliveries[d.delivery];
  if (d.active && d.feedback === "replied") {
    if (item.blocked) return "受阻";
    if (item.status === "review") return "待验收";
    if (resumedAfterHelp(d, item)) return "进行中";
  }
  if (d.feedback !== "none") return feedback[d.feedback];
  if (stopVerified(d)) return "已核实停止";
  if (waitingForRuntime(d)) return "等待恢复";
  if (!d.target_session_id && d.active) return "自动分配中";
  if (d.accepted_at) return "已接单";
  if (d.delivery === "delivered" && d.accepted_at === null) return "待接单";
  return deliveries[d.delivery];
}

function itemRank(item: TaskItem) {
  return item.blocked ? 0 : item.status==="review" ? 1 :
    item.status==="completed" || item.status==="cancelled" ? 3 : 2;
}

export type AttentionCounts = {
  blocked?: number; review?: number; checks?: number; replies?: number; issues?: number;
};

export type TaskCounts = AttentionCounts & {
  total: number; completed: number; cancelled?: number; blocked: number; review: number;
};

export function progressTotal(counts: Pick<TaskCounts, "total" | "cancelled">) {
  return counts.total - (counts.cancelled ?? 0);
}

export function attention(counts?: AttentionCounts) {
  return [
    counts?.checks && "待核实",
    counts?.issues && "派工异常",
    counts?.blocked && "受阻",
    counts?.review && "待验收",
    // A submission and a request for help are already counted as replies.
    (counts?.replies ?? 0) > (counts?.review ?? 0) + (counts?.blocked ?? 0) && "有回信",
  ].filter((label): label is string => !!label);
}

export function requiresCheck(d: DispatchState) {
  return needsStopCheck(d) || (d.delivery === "uncertain" && !stopVerified(d));
}

type Round = DispatchState & { id: string; item_id: string; round: number };

// One row per item, even if more than one round needs attention.
export function itemRows<I extends TaskItem, D extends Round>(
  items: I[], rounds: D[] = [],
) {
  const byItem = new Map<string, D[]>();
  for (const round of rounds) {
    const list = byItem.get(round.item_id);
    if (list) list.push(round);
    else byItem.set(round.item_id, [round]);
  }
  return items.map(item => {
    const history = (byItem.get(item.id) ?? []).sort((a,b) => b.round - a.round);
    const active = history.find(d => d.active);
    const check = history.find(requiresCheck);
    const flags = attention({
      checks: Number(!!check), issues: Number(!!item.issue),
      replies: Number(active?.feedback === "replied" && !resumedAfterHelp(active, item) && !item.blocked && item.status !== "review"),
      blocked: Number(!!item.blocked), review: Number(item.status === "review"),
    });
    const stage = item.status && itemStatus[item.status];
    const states = stage ? [stage, ...flags.filter(f => f !== stage)] : flags;
    return { item, history, active, check, flags, states };
  }).sort((a,b) => Number(!!b.flags.length) - Number(!!a.flags.length) || itemRank(a.item) - itemRank(b.item));
}

// Count each item once, even if a reply and a delivery issue both need attention.
export function filterItems<R extends {item: TaskItem; flags: string[]}>(rows: R[], filter: string, allStages = false) {
  const current = rows.filter(r => r.item.status !== "cancelled");
  const cancelled = rows.length - current.length;
  const focused = current.filter(r => r.flags.length);
  const blocked = current.filter(r => r.item.blocked);
  const shown = filter === "all" ? current : filter === "attention" ? focused :
    filter === "blocked" ? blocked : rows.filter(r => r.item.status === filter);
  const filters = [
    {value:"all", label:cancelled ? "未取消" : "全部", count:current.length},
    {value:"attention", label:"需关注", count:focused.length},
    {value:"blocked", label:"受阻", count:blocked.length},
  ];
  for (const [value, label] of Object.entries(itemStatus)) {
    if (value === "cancelled") {
      if (!cancelled && filter !== value) continue;
    } else if (!allStages && value !== "review") continue;
    filters.push({value, label, count:rows.filter(r => r.item.status === value).length});
  }
  return { shown, filters };
}

interface TaskLead {
  lead_session_id?: string | null;
  owner_name?: string | null;
}

export function taskLeadLabel(task?: TaskLead | null) {
  if (!task?.lead_session_id) return "未指定";
  return task.owner_name || "会话 · " + task.lead_session_id.slice(0, 8);
}
