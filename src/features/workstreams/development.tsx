import type { TaskDevelopment } from "../../types";

export const developmentLabels = {
  ready: "分支就绪",
  pending_merge: "待合并",
  merged: "已合并",
  removed: "合入未核实",
  blocked: "合并受阻",
  pending: "准备中",
  conflict: "合并冲突",
} satisfies Record<TaskDevelopment["state"], string>;

export const cleanupLabels = {
  pending_merge: "待合并",
  incomplete: "交付不完整",
  modified: "未提交修改",
  occupied: "目录被占用",
  residual: "残留文件",
  blocked: "清理受阻",
} satisfies Record<NonNullable<TaskDevelopment["cleanup_status"]>, string>;

export function developmentStatus(row: TaskDevelopment) {
  return row.cleanup_status ? cleanupLabels[row.cleanup_status] : developmentLabels[row.state];
}

export function pendingMerge(row: TaskDevelopment) {
  return row.state === "pending_merge" || row.state === "conflict";
}

type Branch = { branch: string; target?: string | null; merged_into?: string };

export function branchSummary(row: Branch & Pick<TaskDevelopment, "ahead" | "behind" | "dirty">) {
  const target = row.merged_into ?? row.target;
  return [target ? `${row.branch} → ${target}` : row.branch, branchChanges(row)].filter(Boolean).join(" · ");
}

export function branchChanges(row: Pick<TaskDevelopment, "ahead" | "behind" | "dirty">) {
  return [
    row.ahead && `领先 ${row.ahead}`,
    row.behind && `落后 ${row.behind}`,
    row.dirty && "有未提交修改",
  ].filter(Boolean).join(" · ");
}

export function BranchName({ branch, target }: Branch) {
  return <span className="development-branch" title={target ? `${branch} → ${target}` : branch}>
    <span className="truncate">{branch}</span>
    {target && <>→<span className="truncate">{target}</span></>}
  </span>;
}
