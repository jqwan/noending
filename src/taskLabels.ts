export const taskStatus = { draft:"草稿", active:"进行中", paused:"已暂停", completed:"已完成", cancelled:"已取消" };
export const itemStatus = { pending:"待处理", active:"进行中", blocked:"受阻", review:"待验收", completed:"已完成", cancelled:"已取消" };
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
  return ref ? "远程设备 " + ref.peer.slice(0, 8) + " · 会话 " + ref.id.slice(0, 8) : address;
}

export function reviewText(raw?: string) {
  if (!raw) return "";
  try {
    const r = JSON.parse(raw);
    if (typeof r?.approved === "boolean") return [r.result_version, r.approved ? "通过" : "退回", r.text].filter(Boolean).join(" · ");
  } catch { /* An unstructured explanation is still readable. */ }
  return raw;
}
export type DispatchState = {
  target_session_id: string | null;
  accepted_at?: string | null;
  automatic?: boolean;
  attempt?: 1 | 2;
  issue?: string;
  delivery: keyof typeof deliveries;
  feedback: keyof typeof feedback;
  active: boolean;
  stop_verified?: boolean;
  verified_stop?: string;
};

export function stopVerified(d: DispatchState) {
  // Shared views receive only a boolean. Older desktop results carry the evidence itself.
  return d.stop_verified ?? Boolean(d.verified_stop?.trim());
}

export function needsStopCheck(d: DispatchState) {
  return !d.active && d.delivery === "delivered" && !stopVerified(d);
}

function awaitingReply(d: DispatchState) {
  return d.active && d.feedback === "none" && !stopVerified(d)
    && d.delivery !== "failed" && d.delivery !== "revoked";
}

export function dispatchIssue(d: DispatchState) {
  // A failed attempt may carry the only explanation for the failure.
  if (awaitingReply(d) || (d.delivery === "failed" && d.feedback === "none")) return d.issue?.trim();
}

export function dispatchStatus(d: DispatchState) {
  const pending = awaitingReply(d);
  const assigning = pending && !d.target_session_id && d.delivery !== "uncertain";
  const parts = [assigning ? "自动分配中" : deliveries[d.delivery]];
  if (d.feedback !== "none") parts.push(feedback[d.feedback]);
  else if (pending && !assigning && d.accepted_at) parts.push("已接单");
  else if (!assigning && d.delivery === "delivered") {
    // Older projections have no acceptance information.
    parts.push(pending && d.accepted_at === null ? "待接单" : feedback.none);
  }
  if (needsStopCheck(d)) parts.push("须核实原执行已停止");
  else if (stopVerified(d)) parts.push("已核实停止");
  if (d.automatic && !assigning) parts.push("自动派工");
  if (d.attempt) parts.push(`第 ${d.attempt} 次尝试`);
  return parts.join(" · ");
}

export function dispatchRecord(d: DispatchState) {
  const issue = dispatchIssue(d);
  return [dispatchStatus(d), d.target_session_id && dispatchTarget(d.target_session_id), issue && "异常 · " + issue]
    .filter(Boolean).join(" · ");
}

export function itemRank(item:{status?:string}) {
  return item.status==="blocked" ? 0 : item.status==="review" ? 1 :
    item.status==="completed" || item.status==="cancelled" ? 3 : 2;
}

export type AttentionCounts = {
  blocked?: number; review?: number; checks?: number; replies?: number; reconciliation?: number;
};

export function attention(counts?: AttentionCounts) {
  return [
    counts?.checks && "待核实",
    counts?.reconciliation && "回信待核对",
    counts?.blocked && "受阻",
    counts?.review && "待验收",
    counts?.replies && "有回信",
  ].filter((label): label is string => !!label);
}

export function requiresCheck(d: DispatchState) {
  return needsStopCheck(d) || (d.delivery === "uncertain" && !stopVerified(d));
}

type Round = DispatchState & { id: string; item_id: string; round: number };
type Item = { id: string; status?: keyof typeof itemStatus };

// One row per item, even if more than one round needs attention.
export function itemRows<I extends Item, D extends Round>(
  items: I[], rounds: D[] = [], pending: { dispatch_id: string }[] = [],
) {
  const unmatched = new Set(pending.map(r => r.dispatch_id));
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
    const unlinked = history.find(d => unmatched.has(d.id));
    const replied = active?.feedback === "replied";
    const flags = attention({
      checks: Number(!!check), reconciliation: Number(!!unlinked), replies: Number(replied),
      blocked: Number(item.status === "blocked"), review: Number(item.status === "review"),
    });
    return { item, history, active, check, unlinked, replied, flags };
  }).sort((a,b) => Number(!!b.flags.length) - Number(!!a.flags.length) || itemRank(a.item) - itemRank(b.item));
}

// An agent's siblings share one filter. Ordinary leads are individual sessions.
export function taskOwnerKey(task?: {owner_agent_id?:string|null; lead_session_id?:string|null} | null) {
  return task?.owner_agent_id || (task?.lead_session_id ? "session:" + task.lead_session_id : null);
}
