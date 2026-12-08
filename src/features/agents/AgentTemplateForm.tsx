import { useId, useState } from "react";
import DialogActions from "../../components/DialogActions";
import type { AgentTemplateInput } from "../../types";
import { agentDocuments, introLimit } from "./agentTemplates";

export default function AgentTemplateForm({ initial, busy, onCancel, onSave }: {
  initial?: AgentTemplateInput;
  busy: boolean;
  onCancel: () => void;
  onSave: (input: AgentTemplateInput) => void;
}) {
  const id = useId();
  const [name, setName] = useState(initial?.name ?? "");
  const [documents, setDocuments] = useState(initial?.documents ?? {
    agents: null, soul: null, heartbeat: null, user: null, intro: null,
  });
  const introLength = Array.from(documents.intro?.trim() ?? "").length;

  return <form className="ui-form" onSubmit={event => {
    event.preventDefault();
    if (!busy && name.trim() && introLength <= introLimit) onSave({ name: name.trim(), documents });
  }}>
    <div className="dialog-field">
      <label className="label bold" htmlFor={`${id}-name`}>模板名称</label>
      <input id={`${id}-name`} className="input" type="text" value={name} disabled={busy} data-dialog-autofocus required
        onChange={event => setName(event.target.value)} />
    </div>
    <p className="dialog-confirm-copy small">新建时只复制模板中已填写的文档。</p>
    <div className="dialog-form-columns">
      {agentDocuments.map(({ file, filename }) => (
        <div className="dialog-field" key={file}>
          <label className="label bold" htmlFor={`${id}-${file}`}>{filename}</label>
          <textarea id={`${id}-${file}`} className="input textarea" rows={4} value={documents[file] ?? ""} disabled={busy}
            aria-invalid={file === "intro" && introLength > introLimit}
            aria-describedby={file === "intro" ? `${id}-intro-length` : undefined}
            onChange={event => {
              const value = event.target.value;
              setDocuments(current => ({ ...current, [file]: value.trim() ? value : null }));
            }} />
          {file === "intro" && <span id={`${id}-intro-length`} className="muted small">{introLength} / {introLimit} 字</span>}
        </div>
      ))}
    </div>
    <DialogActions>
      <button type="button" className="btn ghost" onClick={onCancel} disabled={busy}>取消</button>
      <button type="submit" className="btn primary" disabled={busy || !name.trim() || introLength > introLimit}>保存</button>
    </DialogActions>
  </form>;
}
