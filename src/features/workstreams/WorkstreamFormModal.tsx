import "./workstreams.css";
import DialogActions from "../../components/DialogActions";
import { useEffect, useRef, useState } from "react";
import { api } from "../../api";
import Icon from "../../components/Icon";
import { Modal } from "../../components/common";
import WorkstreamAgentPicker from "./WorkstreamAgentPicker";
import WorkstreamProjectPickerModal from "./WorkstreamProjectPickerModal";
import type { TeamAgent, ProjectCardData, Workstream, WorkstreamProject } from "../../types";

/** Projects are explicit memberships; editing a task never expands directories. */
export default function WorkstreamFormModal({ onClose,onCreated,onSaved,workstream,projects: initialProjects=[],initialProjectId, agents: initialAgents=[] }: {
  onClose: () => void; onCreated?: (w:Workstream)=>void; onSaved?:()=>void;
  workstream?:Workstream; projects?:WorkstreamProject[]; initialProjectId?:string; agents?: TeamAgent[];
}) {
  const [title,setTitle]=useState(workstream?.title ?? "");
  const [description,setDescription]=useState(workstream?.description ?? "");
  const [projects,setProjects]=useState<ProjectCardData[]>([]);
  const [selected,setSelected]=useState<string[]>(()=>workstream ? initialProjects.map(p=>p.id) : initialProjectId && initialProjectId!=="none" ? [initialProjectId]:[]);
  const [baselineProjects] = useState(selected);
  const [agents,setAgents]=useState(initialAgents);
  const [baselineAgents]=useState(initialAgents);
  const [agentPicker,setAgentPicker]=useState(false);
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

  useEffect(() => {
    if (!workstream && projects.length > 0) {
      setSelected((ids) => ids.filter((id) => projects.some((p) => p.id === id)));
    }
  }, [projects, workstream]);

  const save = async () => {
    if (pending.current || !title.trim()) return;
    pending.current = true;
    setBusy(true);
    setError("");
    try {
      if (workstream) {
        const projectsChanged = selected.length !== baselineProjects.length || selected.some(id => !baselineProjects.includes(id));
        const add = agents.filter(a => !baselineAgents.some(b => a.id === b.id)).map(a => a.id);
        const remove = baselineAgents.filter(a => !agents.some(b => a.id === b.id)).map(a => a.id);
        await api.updateWorkstream({ ...workstream, title: title.trim(), description: description.trim() },
          projectsChanged ? selected : undefined, add, remove);
        onSaved?.();
      } else {
        const created = await api.createWorkstream(title.trim(), description.trim(), selected, agents.map(a => a.id));
        onCreated?.(created);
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
            placeholder={"目标：要解决的问题、希望达到的结果\n\n现状：当前已做到哪里、主要还缺什么"}
          />
        </label>
        <div className="field workstream-projects-field">
          <div className="row between" style={{ marginBottom: 6, alignItems: "center" }}>
            <div className="row" style={{ alignItems: "center", gap: 6 }}>
              <span>关联项目</span>
              <button
                type="button"
                className="btn ghost icon-button small"
                title="添加关联项目"
                aria-label="添加关联项目"
                disabled={busy}
                onClick={() => setPickerModalOpen(true)}
              >
                <Icon name="plus" />
              </button>
            </div>
            <span className="muted small">可选，可多选</span>
          </div>

          {selected.length > 0 ? (
            <div className="workstream-project-chips">
              {selected.map((id) => {
                const project = projects.find((p) => p.id === id) ?? initialProjects.find((p) => p.id === id);
                return (
                  <div className="workstream-project-chip" key={id}>
                    <Icon name="project" />
                    <span>{project?.name ?? id}</span>
                    <button
                      type="button"
                      className="workstream-project-chip-remove"
                      disabled={busy}
                      aria-label={`移除项目 ${project?.name ?? id}`}
                      onClick={() => setSelected((ids) => ids.filter((p) => p !== id))}
                    >
                      <Icon name="close" />
                    </button>
                  </div>
                );
              })}
            </div>
          ) : (
            <div className="muted small" style={{ marginTop: 2, marginBottom: 4 }}>
              暂未关联项目
            </div>
          )}
        </div>
        <div className="field workstream-projects-field">
          <div className="row"><span>关联智能体</span>
            <button type="button" className="btn ghost icon-button small" disabled={busy} title="选择关联智能体"
              aria-label="选择关联智能体" onClick={() => setAgentPicker(true)}><Icon name="plus" /></button></div>
          {agents.length ? <div className="workstream-project-chips">{agents.map(a => <div className="workstream-project-chip" key={a.id}>
            <Icon name="spark" /><span>{a.name}</span><button type="button" className="workstream-project-chip-remove" disabled={busy}
              aria-label={`移除智能体 ${a.name}`} onClick={() => setAgents(old => old.filter(item => item.id !== a.id))}><Icon name="close" /></button>
          </div>)}</div> : <span className="muted small">暂未关联智能体</span>}
        </div>
        {error && <p role="alert" className="warning" style={{ margin: "4px 0 0" }}>{error}</p>}
        <DialogActions>
            <button type="button" className="btn" disabled={busy} onClick={onClose}>
              取消
            </button>
            <button type="submit" className="btn primary" disabled={busy || !title.trim()}>
              {busy ? "保存中…" : workstream ? "保存" : "创建"}
            </button>
        </DialogActions>
      </form>
      {agentPicker && <WorkstreamAgentPicker initial={agents} onClose={() => setAgentPicker(false)}
        onConfirm={selectedAgents => setAgents(selectedAgents)} />}
      {pickerModalOpen && (
        <WorkstreamProjectPickerModal
          initialSelectedIds={selected}
          projects={projects}
          onProjectsChange={(next) => setProjects(next)}
          onClose={() => setPickerModalOpen(false)}
          onConfirm={(nextSelected) => {
            setSelected(nextSelected);
          }}
        />
      )}
    </Modal>
  );
}
