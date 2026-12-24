import PageActionMenu from "../../components/PageActionMenu";
import DialogActions from "../../components/DialogActions";
import { useEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { api } from "../../api";
import { notifyDataChanged, type Route } from "../../app/routes";
import Icon from "../../components/Icon";
import { Modal } from "../../components/common";
import { showToast } from "../../components/Toast";
import type { Project, ProjectPurpose, ProjectDeletionImpact } from "../../types";
import { ReadFailure } from "../../components/ActionDialog";
import { clearWorkstreamCardsCache } from "../workstreams/useWorkstreamCards";
import { taskOverview } from "../workstreams/taskSpace";
import "./projectBoard.css";
import { clearProjectCardsCache } from "./projectCardsCache";
import { clearProjectDetailCache } from "./projectDetailCache";

export type LifecycleProject = Pick<Project, "id" | "name" | "visibility"> & {
  purpose?: ProjectPurpose | null;
  is_agent?: boolean;
  session_count: number;
};

function canDeleteProject(project: LifecycleProject) {
  return project.visibility === "archived" && !project.purpose && project.session_count === 0;
}

function ImpactList({ title, tasks, destructive }: {
  title: string; tasks: ProjectDeletionImpact["delete_tasks"]; destructive?: boolean;
}) {
  if (!tasks.length) return null;
  return <details className="project-delete-impact" open={tasks.length <= 5}>
    <summary className={destructive ? "danger" : undefined}>{title}（{tasks.length}）</summary>
    <ul>{tasks.map(task => <li key={task.id} title={task.id}>{task.title}</li>)}</ul>
  </details>;
}

export function ProjectDeleteModal({ projects, replacement, onClose, onDeleted, label = "项目" }: {
  projects: LifecycleProject[];
  replacement?: Route;
  onClose: () => void;
  onDeleted?: () => void;
  label?: "项目" | "智能体项目";
}) {
  // Preview and apply the same frozen set. Deleting two linked projects
  // together can remove a task that either project alone would retain.
  const [targets] = useState(projects);
  const [ids] = useState(() => targets.map(p => p.id));
  const [impact, setImpact] = useState<ProjectDeletionImpact>();
  const [failure, setFailure] = useState("");
  const [attempt, setAttempt] = useState(0);
  const [busy, setBusy] = useState(false);
  const inFlight = useRef(false);
  useEffect(() => {
    let active = true;
    api.projectDeletionImpact(ids).then(snapshot => {
      if (active) setImpact(snapshot);
    }, error => {
      if (active) setFailure(String(error));
    });
    return () => { active = false; };
  }, [ids, attempt]);

  const remove = async () => {
    if (!impact || inFlight.current) return;
    inFlight.current = true;
    setBusy(true);
    try {
      const { warnings } = await api.deleteProjectsPermanently(ids, impact, replacement);
      invalidateProjectLifecycleCaches();
      clearWorkstreamCardsCache();
      for (const task of [...impact.delete_tasks, ...impact.unlink_tasks]) taskOverview.clear(task.id);
      onClose();
      onDeleted?.();
      showToast(warnings.length ? warnings.join("。") : "已永久删除 " + ids.length + " 个" + label);
    } catch (error) {
      setImpact(undefined);
      setFailure(String(error));
    } finally {
      inFlight.current = false;
      setBusy(false);
    }
  };
  return (
    <Modal title={"永久删除" + label + "？"} onClose={onClose} closeDisabled={busy}>
      <p className="project-delete-title">确定永久删除 {targets.length === 1 ? "「" + targets[0].name + "」" : targets.length + " 个" + label}？</p>
      {failure ? <ReadFailure message={failure} retry={() => { setFailure(""); setAttempt(n => n + 1); }} />
        : !impact ? <p className="small muted" role="status">正在核对关联任务…</p>
        : <>
          {!!impact.delete_tasks.length && !targets.some(p => p.is_agent) && <p className="small muted">失去最后一个本地项目的任务会永久删除，即使仍关联远程项目。</p>}
          <ImpactList title="同时永久删除任务" tasks={impact.delete_tasks} destructive />
          <ImpactList title="仅解除关联，保留任务" tasks={impact.unlink_tasks} />
          {!impact.delete_tasks.length && !impact.unlink_tasks.length && <p className="muted small">无关联任务。</p>}
        </>}
      {targets.some(p => p.is_agent)
        ? <p className="muted small">智能体设置、信箱、档案目录及其中的文件也会永久删除。此操作无法撤销。</p>
        : <p className="muted small">删除项目登记，磁盘目录和文件会保留。此操作无法撤销。</p>}
      <DialogActions>
        <button className="btn" disabled={busy} onClick={onClose}>取消</button>
        <button className="btn danger" disabled={busy || !impact} onClick={() => void remove()}>{busy ? "删除中…" : "永久删除"}</button>
      </DialogActions>
    </Modal>
  );
}

export function invalidateProjectLifecycleCaches() {
  clearProjectCardsCache();
  clearProjectDetailCache();
}

export function BulkProjectDeleteAction({ projects, label = "项目", replacement }: {
  projects: readonly LifecycleProject[];
  label?: "项目" | "智能体项目";
  replacement?: Route;
}) {
  const [targets, setTargets] = useState<LifecycleProject[] | null>(null);
  const deletable = projects.filter(canDeleteProject);
  return <>
    <button type="button" className="btn ghost icon-button danger" aria-label="删除全部"
      title={"删除全部可删除的已归档" + label}
      disabled={!deletable.length || !!targets} onClick={() => setTargets(deletable)}><Icon name="trash" /></button>
    {targets && createPortal(<ProjectDeleteModal projects={targets} replacement={replacement}
      label={label} onClose={() => setTargets(null)} />, document.body)}
  </>;
}

export default function ProjectLifecycleActions({ project, onChanged, onDeleted, onRequestDelete, replacement, menu }: {
  project: LifecycleProject;
  onChanged: () => void;
  onDeleted?: () => void;
  onRequestDelete?: (project: LifecycleProject) => void;
  replacement?: Route;
  menu?: boolean;
}) {
  const mounted = useRef(true);
  useEffect(() => { mounted.current = true; return () => { mounted.current = false; }; }, []);
  const [busy, setBusy] = useState(false);
  const busyRef = useRef(false);
  const [confirmDelete, setConfirmDelete] = useState(false);
  const archived = project.visibility === "archived";
  const toggleArchive = async () => {
    if (busyRef.current) return;
    busyRef.current = true;
    setBusy(true);
    try {
      if (archived) await api.restoreProject(project.id);
      else await api.archiveProject(project.id);
      invalidateProjectLifecycleCaches();
      if (mounted.current) onChanged();
      notifyDataChanged(["projects"]);
      showToast(archived ? "项目已恢复" : "项目已归档");
    } catch (e) {
      showToast(`操作失败：${String(e)}`);
    } finally {
      busyRef.current = false;
      setBusy(false);
    }
  };
  const actions = <>
    <button role={menu ? "menuitem" : undefined} className={menu ? "popup-menu-item" : "btn ghost icon-button"} aria-label={archived ? "恢复项目" : "归档项目"}
      title={archived ? "恢复项目" : "归档项目"} disabled={busy} onClick={() => void toggleArchive()}>
      <Icon name={archived ? "unarchive" : "archive"} />{menu && (archived ? "恢复项目" : "归档项目")}
    </button>
    {archived && !project.purpose && (
      <button role={menu ? "menuitem" : undefined} className={menu ? "popup-menu-item danger" : "btn ghost icon-button danger"} aria-label="永久删除项目"
        title={project.session_count > 0 ? "项目仍有关联会话，不能永久删除" : "永久删除项目"}
        disabled={busy || !canDeleteProject(project)} onClick={() => {
          if (onRequestDelete) onRequestDelete(project);
          else setConfirmDelete(true);
        }}>
        <Icon name="trash" />{menu && "永久删除项目"}
      </button>
    )}
  </>;
  return (
    <>
      {menu ? <PageActionMenu busy={busy}>{actions}</PageActionMenu> : actions}
      {!onRequestDelete && confirmDelete && <ProjectDeleteModal projects={[project]} replacement={replacement}
        onClose={() => setConfirmDelete(false)} onDeleted={() => { if (mounted.current) onDeleted?.(); }} />}
    </>
  );
}
