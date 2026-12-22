import { useId, useState } from "react";
import DialogActions from "../../components/DialogActions";
import type { AgentTemplateInput } from "../../types";

export default function AgentTemplateForm({ initial, busy, onCancel, onSave }: {
  initial?: AgentTemplateInput;
  busy: boolean;
  onCancel: () => void;
  onSave: (input: AgentTemplateInput) => void;
}) {
  const id = useId();
  const [name, setName] = useState(initial?.name ?? "");
  const [guide, setGuide] = useState(initial?.documents.agents ?? "");
  const valid = Boolean(name.trim());

  return <form className="ui-form" onSubmit={event => {
    event.preventDefault();
    if (!busy && valid) onSave({ name: name.trim(), documents: { agents: guide.trim() ? guide : null } });
  }}>
    <div className="dialog-field">
      <label className="label bold" htmlFor={`${id}-name`}>模板名称</label>
      <input id={`${id}-name`} className="input" type="text" value={name} disabled={busy} data-dialog-autofocus required
        onChange={event => setName(event.target.value)} />
    </div>
    <div className="dialog-field">
      <label className="label bold" htmlFor={`${id}-agents`}>AGENTS.md</label>
      <textarea id={`${id}-agents`} className="input textarea" rows={8} placeholder="留空时使用默认运行指南"
        value={guide} disabled={busy} onChange={event => setGuide(event.target.value)} />
    </div>
    <DialogActions>
      <button type="button" className="btn ghost" onClick={onCancel} disabled={busy}>取消</button>
      <button type="submit" className="btn primary" disabled={busy || !valid}>保存</button>
    </DialogActions>
  </form>;
}
