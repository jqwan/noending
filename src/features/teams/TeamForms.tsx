import { useId, useState } from "react";
import DialogActions from "../../components/DialogActions";
import type { TeamInput } from "../../types";

type FormProps = { busy: boolean; onCancel: () => void };

export function TeamForm({ team, busy, onCancel, onSave }: FormProps & {
  team: TeamInput; onSave: (input: TeamInput) => void;
}) {
  const id = useId();
  const [input, setInput] = useState<TeamInput>(() => ({
    name: team.name, description: team.description, guidelines: team.guidelines,
  }));
  const name = input.name.trim();
  const changed = name !== team.name || input.description !== team.description || input.guidelines !== team.guidelines;
  return <form className="team-edit-form" onSubmit={event => {
    event.preventDefault();
    if (!busy && name && changed) onSave({ ...input, name });
  }}>
    <div className="team-edit-fields">
      <div className="dialog-field">
        <label className="label bold" htmlFor={`${id}-name`}>团队名称</label>
        <input type="text" className="input" id={`${id}-name`} data-dialog-autofocus required disabled={busy} value={input.name}
          onChange={event => setInput({ ...input, name: event.target.value })} />
      </div>
      <div className="dialog-field">
        <label className="label bold" htmlFor={`${id}-description`}>团队目标</label>
        <textarea className="input textarea" id={`${id}-description`} rows={3} disabled={busy} value={input.description}
          onChange={event => setInput({ ...input, description: event.target.value })} />
      </div>
      <div className="dialog-field team-edit-guidelines">
        <label className="label bold" htmlFor={`${id}-guidelines`}>协作约定</label>
        <textarea className="input textarea" id={`${id}-guidelines`} rows={9} disabled={busy} value={input.guidelines}
          onChange={event => setInput({ ...input, guidelines: event.target.value })} />
      </div>
    </div>
    <DialogActions>
      <button type="button" className="btn" disabled={busy} onClick={onCancel}>取消</button>
      <button type="submit" className="btn primary" disabled={busy || !name || !changed}>保存团队</button>
    </DialogActions>
  </form>;
}
