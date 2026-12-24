import "./workstreams.css";
import {useTaskWrite} from "./taskSpace";
import DialogActions from "../../components/DialogActions";
import { useEffect, useRef, useState } from "react";
import { api } from "../../api";
import Icon from "../../components/Icon";
import { Modal } from "../../components/common";
import { DeviceMark } from "../workspaces/linked";
import { hasLocalTaskProject, projectLabel } from "./taskPeers";
import ProjectPickerModal from "../projects/ProjectPickerModal";
import type { ProjectCardData, Workstream, WorkstreamProject } from "../../types";

/** Projects are explicit memberships; editing a task never expands directories. */
export default function WorkstreamFormModal({ onClose,onCreated,onSaved,workstream,projects: initialProjects=[],initialProjectId }: {
  onClose: () => void; onCreated?: (w:Pick<Workstream,"id"|"title">)=>void; onSaved?:()=>void;
  workstream?:Workstream; projects?:WorkstreamProject[]; initialProjectId?:string;
}) {
  const write = useTaskWrite(workstream?.id ?? "");
  const [title,setTitle]=useState(workstream?.title ?? "");
  const [description,setDescription]=useState(workstream?.description ?? "");
  const [remoteProjects, setRemoteProjects] = useState<WorkstreamProject[]>([]);
  const [projects,setProjects]=useState<ProjectCardData[]>();
  const [selected,setSelected]=useState<string[]>(()=>workstream ? initialProjects.map(p=>p.id) : initialProjectId && initialProjectId!=="none" && initialProjectId!=="noending-system" ? [initialProjectId]:[]);
  const [baselineProjects] = useState(selected);
  const [pickerModalOpen, setPickerModalOpen] = useState(false);
  const [busy,setBusy]=useState(false);
  const [error,setError]=useState("");
  const pending=useRef(false);
  useEffect(() => {
    let active = true;
    api.listProjectCards()
      .then((p) => {
        if (active) setProjects(p);
      })
      .catch((e) => {
        if (active) setError(String(e));
      });
    return () => {
      active = false;
    };
  }, []);

  const projectFor = (id: string) => projects?.find(p => p.id === id) ?? remoteProjects.find(p => p.id === id)
    ?? initialProjects.find(p => p.id === id);
  const hasLocal = hasLocalTaskProject(selected);
  const fixed = Boolean(workstream && initialProjects.some(p => p.is_agent));
  const internal = fixed || selected.some(id => projectFor(id)?.is_agent);

  const save = async () => {
    if (pending.current || !title.trim() || !hasLocal) return;
    pending.current = true;
    setBusy(true);
    setError("");
    try {
      if (workstream) {
        const projectsChanged = selected.length !== baselineProjects.length || selected.some(id => !baselineProjects.includes(id));
        const fields = {title:title.trim(),description:description.trim()};
        const changes = Object.entries(fields).filter(([key,value]) => (workstream[key as keyof typeof fields] ?? "")!==value);
        if (changes.length || projectsChanged) await write({kind:"task_update",version:workstream.version,
          ...Object.fromEntries(changes),...(projectsChanged && {project_ids:selected})});
        onSaved?.();
      } else {
        const created = await write({kind:"task_create",title:title.trim(),description:description.trim(),project_ids:selected});
        const id = created.id || created.task_id;
        if (id) onCreated?.({id,title:title.trim()});
      }
      onClose();
    } catch (e) {
      setError(String(e));
    } finally {
      pending.current = false;
      setBusy(false);
    }
  };

  return (
    <Modal title={workstream ? "编辑任务" : "新建任务"} onClose={onClose} closeDisabled={busy}>
      <form className="ui-form" onSubmit={(e) => { e.preventDefault(); void save(); }}>
        <label className="field">
          <span>标题</span>
          <input
            type="text"
            data-dialog-autofocus
            value={title}
            onChange={(e) => setTitle(e.target.value)}
            disabled={busy}
            placeholder="例如：重构前端路由与组件库..."
          />
        </label>
        <label className="field">
          <span>描述</span>
          <textarea
            value={description}
            onChange={(e) => setDescription(e.target.value)}
            disabled={busy}
            rows={5}
            placeholder="记录需求、已确认的方案和验收标准"
          />
        </label>
        {!!workstream?.pending_count && <p className="small flow-warn">变更要求或关联项目会撤销尚未投递的调度，请先核实。</p>}
        {!workstream && <p className="small muted">先保存为草稿，在任务详情指定负责会话后开始执行。</p>}
        <div className="field workstream-projects-field">
          <div className="row between" style={{ marginBottom: 6, alignItems: "center" }}>
            <div className="row" style={{ alignItems: "center", gap: 6 }}>
              <span>关联项目</span>
              {!internal && <button
                type="button"
                className="btn ghost icon-button small"
                title="添加关联项目"
                aria-label="添加关联项目"
                disabled={busy}
                onClick={() => setPickerModalOpen(true)}
              >
                <Icon name="plus" />
              </button>}
            </div>
            <span className="muted small">{internal ? "仅该智能体的会话可负责" : "至少一个本地项目"}</span>
          </div>

          {selected.length > 0 ? (
            <div className="workstream-project-chips">
              {selected.map((id) => {
                const project = projectFor(id);
                const { name, workspace, label } = projectLabel(project ?? { id, name: id });
                return (
                  <div className="workstream-project-chip" key={id}>
                    <Icon name={project?.is_agent ? "spark" : "project"} />
                    <span className="truncate" title={name}>{name}</span>
                    {workspace && <DeviceMark name={workspace} />}
                    {!fixed && <button
                      type="button"
                      className="workstream-project-chip-remove"
                      disabled={busy}
                      aria-label={`移除项目 ${label}`}
                      onClick={() => setSelected((ids) => ids.filter((p) => p !== id))}
                    >
                      <Icon name="close" />
                    </button>}
                  </div>
                );
              })}
            </div>
          ) : (
            <div className="muted small" style={{ marginTop: 2, marginBottom: 4 }}>
              请选择本地项目
            </div>
          )}
        </div>
        {error && <p role="alert" className="warning" style={{ margin: "4px 0 0" }}>{error}</p>}
        <DialogActions>
            <button type="button" className="btn" disabled={busy} onClick={onClose}>
              取消
            </button>
            <button type="submit" className="btn primary" disabled={busy || !title.trim() || !hasLocal}>
              {busy ? "保存中…" : workstream ? "保存" : "创建"}
            </button>
        </DialogActions>
      </form>
      {pickerModalOpen && (
        <ProjectPickerModal
          allowAgent={!workstream}
          initialSelectedIds={selected}
          projects={projects}
          initialProjects={[...remoteProjects, ...initialProjects]}
          onProjectsChange={setProjects}
          onClose={() => setPickerModalOpen(false)}
          onConfirm={(nextSelected, remote) => {
            setRemoteProjects(remote);
            setSelected(nextSelected);
          }}
        />
      )}
    </Modal>
  );
}
