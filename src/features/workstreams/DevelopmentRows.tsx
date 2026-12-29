import { useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import type { Route } from "../../app/routes";
import CompactPath from "../../components/CompactPath";
import { DetailList, DetailListRow } from "../../components/DetailSection";
import Icon from "../../components/Icon";
import type { TaskDevelopment, WorkstreamCardData } from "../../types";
import { BranchName, branchChanges, branchSummary, developmentStatus } from "./development";

type Navigate = (route: Route) => void;

function BranchRow({ task, branch, navigate }: {
  task: WorkstreamCardData;
  branch: TaskDevelopment;
  navigate: Navigate;
}) {
  const [checked, setChecked] = useState<TaskDevelopment>();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const project = task.projects.find(p => p.id === branch.project_id);
  const local = project && !project.workspace && !project.id.startsWith("peer:");
  const row = checked ?? branch;
  const status = developmentStatus(row);
  const root = local && !row.external_removed && row.state !== "blocked" && row.root_id;
  const check = async () => {
    if (busy || !local) return;
    setBusy(true);
    setError("");
    try {
      const result = await invoke<TaskDevelopment>("check_task_merge", { taskId: task.id, projectId: project.id });
      if (result.project_id !== project.id || result.branch !== branch.branch || result.target !== branch.target) {
        throw new Error("开发分支已变化，请刷新后重试");
      }
      setChecked(result);
    } catch (e) {
      setChecked(undefined);
      setError(String(e));
    } finally {
      setBusy(false);
    }
  };
  return <DetailListRow icon={<Icon name="git" />}
    title={<BranchName branch={row.branch} target={row.merged_into ?? row.target} />}
    titleHint={local && row.path ? row.path : branchSummary(row)}
    description={<>
      {[project && task.projects.length > 1 && project.name, branchChanges(row)].filter(Boolean).join(" · ")}
      {local && row.path && <CompactPath path={row.path} />}
      {row.external_removed && row.merged_head && <span className="development-reason" title={row.merged_head}>
        工作树已在外部移除，已核实提交 {row.merged_head.slice(0, 8)} 合入
      </span>}
      {row.reason && <span className="development-reason">{row.reason}</span>}
      {error && <span className="development-reason flow-warn" role="alert">{error}</span>}
    </>}
    onOpen={root ? () => navigate({ view: "project", projectId: project.id, initialTitle: project.name,
      fileRootId: root, ...(project.is_agent && { fromAgents: true }) }) : undefined}
    openLabel={root ? `在文件面板查看 ${row.branch}` : undefined}
    meta={<span role="status" className="task-state" data-state={status}>{status}</span>}
    actions={local && !row.external_removed && row.state !== "blocked" && row.state !== "merged" && row.state !== "pending" && <button type="button" className="btn small ghost" disabled={busy} onClick={check}
      title={`检查 ${branch.branch} 合入 ${branch.target} 时的冲突`}>{busy ? "检查中…" : "检查冲突"}</button>}
  />;
}

export default function DevelopmentRows({ task, navigate }: { task: WorkstreamCardData; navigate: Navigate }) {
  const issue = task.cleanup_issue && !task.development?.some(b => b.cleanup_status && b.cleanup_status !== "pending_merge");
  if (!task.development?.length && !issue) return null;
  return <DetailList label="开发分支">
    {issue && <DetailListRow icon={<Icon name="git" />} title={task.delivery_incomplete ? "交付不完整" : "工作树清理受阻"}
      description={task.cleanup_issue} />}
    {task.development?.map(branch =>
      // Keep a manual check across identical polling results, discard it when the source changes.
      <BranchRow key={JSON.stringify([task.id, branch])} task={task} branch={branch} navigate={navigate} />)}
  </DetailList>;
}
