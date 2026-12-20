export const taskStatus = { draft:"草稿", active:"进行中", paused:"已暂停", completed:"已完成", cancelled:"已取消" };
export const itemStatus = { pending:"待处理", active:"进行中", blocked:"受阻", review:"待验收", completed:"已完成", cancelled:"已取消" };
export const priorityLabels = { low:"低", normal:"普通", high:"高", urgent:"紧急" };
export const deliveries = {queued:"排队中",sending:"发送中",delivered:"已投递",uncertain:"送达待核实",failed:"投递失败",revoked:"已撤销"};
export const feedback = {none:"未回复",replied:"已回复",ended:"已结束",superseded:"已改派"};

export function reviewText(raw?: string) {
  if (!raw) return "";
  try {
    const r = JSON.parse(raw);
    if (typeof r?.approved === "boolean") return [r.result_version, r.approved ? "通过" : "退回", r.text].filter(Boolean).join(" · ");
  } catch { /* An unstructured explanation is still readable. */ }
  return raw;
}
export function dispatchStatus(d: {delivery:keyof typeof deliveries; feedback:keyof typeof feedback}) {
  return deliveries[d.delivery] + (d.delivery === "delivered" || d.feedback !== "none" ? " · " + feedback[d.feedback] : "");
}
export function itemRank(item:{status?:string}) {
  return item.status==="blocked" ? 0 : item.status==="review" ? 1 :
    item.status==="completed" || item.status==="cancelled" ? 3 : 2;
}
