import { useWorkspaceTeam } from "../teams/teamResources";
import { teamLabels } from "../teams/positionRules";
import { useId, useState } from "react";
import DialogActions from "../../components/DialogActions";
import type { AgentTemplateDocuments, AgentTemplateInput } from "../../types";
import { agentDocuments, introLimit } from "./agentTemplates";
import SpecialtyField, { validSpecialty } from "./SpecialtyField";

export default function AgentTemplateForm({ initial, busy, onCancel, onSave }: {
  initial?: AgentTemplateInput;
  busy: boolean;
  onCancel: () => void;
  onSave: (input: AgentTemplateInput) => void;
}) {
  const id = useId();
  const { team } = useWorkspaceTeam();
  const [shared, setShared] = useState(initial?.allow_team_create ?? false);
  const [name, setName] = useState(initial?.name ?? "");
  const [documents, setDocuments] = useState<AgentTemplateDocuments>(initial?.documents ?? {
    agents: null, soul: null, heartbeat: null, user: null, peers: null, intro: null,
  });
  const introLength = Array.from(documents.intro?.trim() ?? "").length;
  const valid = Boolean(name.trim()) && introLength <= introLimit && validSpecialty(documents.specialty ?? "");

  return <form className="ui-form" onSubmit={event => {
    event.preventDefault();
    if (!busy && valid) onSave({ allow_team_create: shared, name: name.trim(), documents: { ...documents, specialty: documents.specialty?.trim() || null } });
  }}>
    <div className="dialog-form-columns">
      <div className="dialog-field">
        <label className="label bold" htmlFor={`${id}-name`}>模板名称</label>
        <input id={`${id}-name`} className="input" type="text" value={name} disabled={busy} data-dialog-autofocus required
          onChange={event => setName(event.target.value)} />
      </div>
      <SpecialtyField value={documents.specialty ?? ""} disabled={busy}
        onChange={specialty => setDocuments(current => ({ ...current, specialty }))} />
    </div>
    <div className="dialog-field">
      <div className="agent-card-form-row">
        <label className="label bold" htmlFor={`${id}-intro`}>名片简介</label>
        <span id={`${id}-intro-length`} className="muted small">{introLength} / {introLimit} 字</span>
      </div>
      <textarea id={`${id}-intro`} className="input textarea" rows={2} value={documents.intro ?? ""} disabled={busy}
        aria-invalid={introLength > introLimit} aria-describedby={`${id}-intro-length`}
        onChange={event => {
          const value = event.target.value;
          setDocuments(current => ({ ...current, intro: value.trim() ? value : null }));
        }} />
    </div>
    <div className="dialog-form-columns">
      {agentDocuments.filter(({ file }) => file !== "intro").map(({ file, filename }) => (
        <div className={file === "agents" ? "dialog-field agent-template-guide" : "dialog-field"} key={file}>
          <label className="label bold" htmlFor={`${id}-${file}`}>{filename}</label>
          <textarea id={`${id}-${file}`} className="input textarea" rows={3} value={documents[file] ?? ""} disabled={busy}
            onChange={event => {
              const value = event.target.value;
              setDocuments(current => ({ ...current, [file]: value.trim() ? value : null }));
            }} />
        </div>
      ))}
    </div>
    <div className="dialog-field">
      <label className="row gap-2">
        <input type="checkbox" checked={shared} disabled={busy} aria-describedby={`${id}-sharing`}
          onChange={event => setShared(event.target.checked)} />
        允许{teamLabels(team).chief}使用此模板创建智能体
      </label>
      <span id={`${id}-sharing`} className="small muted">仅套用性格、职业专长和名片简介。执行指南和心跳使用默认内容，不复制印象记录。</span>
    </div>
    <DialogActions>
      <button type="button" className="btn ghost" onClick={onCancel} disabled={busy}>取消</button>
      <button type="submit" className="btn primary" disabled={busy || !valid}>保存</button>
    </DialogActions>
  </form>;
}
