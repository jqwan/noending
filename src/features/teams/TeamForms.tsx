import { useId, useState } from "react";
import DialogActions from "../../components/DialogActions";
import { defaultLabels, teamLabels } from "./positionRules";
import type { TeamLabels, TeamInput } from "../../types";

type FormProps = { busy: boolean; onCancel: () => void };

export function TeamForm({ team, busy, onCancel, onSave }: FormProps & {
  team: TeamInput; onSave: (input: TeamInput) => void;
}) {
  const id = useId();
  const [input, setInput] = useState<TeamInput>(() => ({
    name: team.name, description: team.description, guidelines: team.guidelines,
  }));
  const [labels, setLabels] = useState(() => teamLabels(team));
  const fields = Object.keys(defaultLabels) as (keyof TeamLabels)[];
  const normalized = Object.fromEntries(fields.map(key => [key, labels[key].trim()])) as TeamLabels;
  const values = Object.values(normalized);
  const invalid = values.some(text => !text || Array.from(text).length > 24);
  const duplicate = new Set(values.map(text => text.toLowerCase())).size !== fields.length;
  const labelError = invalid ? "每个称呼请填写 1 至 24 个字。" : duplicate ? "团队称呼不能重复。" : "";
  const name = input.name.trim();
  const changed = fields.some(key => normalized[key] !== teamLabels(team)[key]) || name !== team.name || input.description !== team.description || input.guidelines !== team.guidelines;
  return <form className="team-edit-form" onSubmit={event => {
    event.preventDefault();
    if (!busy && name && changed && !labelError) onSave({ ...input, name, labels: normalized });
  }}>
    <div className="team-edit-fields">
      <div className="dialog-field">
        <label className="label bold" htmlFor={`${id}-name`}>团队名称</label>
        <input type="text" className="input" id={`${id}-name`} data-dialog-autofocus required disabled={busy} value={input.name}
          onChange={event => setInput({ ...input, name: event.target.value })} />
      </div>
      <div className="dialog-field">
        <label className="label bold" htmlFor={`${id}-description`}>简介</label>
        <textarea className="input textarea" id={`${id}-description`} rows={3} placeholder="选填，介绍一下这个团队" disabled={busy} value={input.description}
          onChange={event => setInput({ ...input, description: event.target.value })} />
      </div>
      <fieldset className="team-edit-labels" disabled={busy} aria-describedby={labelError ? `${id}-error` : undefined}>
        <legend className="label bold">团队称呼</legend>
        <div className="team-edit-label-grid">
          {fields.map(key => <div className="dialog-field" key={key}>
            <label className="small muted" htmlFor={`${id}-${key}`}>{defaultLabels[key]}</label>
            <input type="text" className="input" id={`${id}-${key}`} required
              value={labels[key]} onChange={event => setLabels({ ...labels, [key]: event.target.value })} />
          </div>)}
        </div>
        {labelError && <p role="alert" className="small error" id={`${id}-error`}>{labelError}</p>}
      </fieldset>
      <div className="dialog-field team-edit-guidelines">
        <label className="label bold" htmlFor={`${id}-guidelines`}>协作约定</label>
        <textarea className="input textarea" id={`${id}-guidelines`} rows={6} disabled={busy} value={input.guidelines}
          onChange={event => setInput({ ...input, guidelines: event.target.value })} />
      </div>
    </div>
    <DialogActions>
      <button type="button" className="btn" disabled={busy} onClick={onCancel}>取消</button>
      <button type="submit" className="btn primary" disabled={busy || !name || !changed || Boolean(labelError)}>保存团队</button>
    </DialogActions>
  </form>;
}
