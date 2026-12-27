import type { TaskDevelopment } from "../../types";

export const developmentLabels = {
  ready: "分支就绪",
  pending_merge: "待合并",
  merged: "已合并",
  blocked: "合并受阻",
  pending: "准备中",
  conflict: "合并冲突",
} satisfies Record<TaskDevelopment["state"], string>;

export function pendingMerge(row: TaskDevelopment) {
  return row.state === "pending_merge" || row.state === "conflict";
}

type Branch = { branch: string; target?: string | null };

export function branchSummary(row: Branch & Pick<TaskDevelopment, "ahead" | "behind" | "dirty">) {
  return [row.target ? `${row.branch} → ${row.target}` : row.branch, branchChanges(row)].filter(Boolean).join(" · ");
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
