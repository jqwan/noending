import { useId, useState } from "react";
import DialogActions from "../../components/DialogActions";
import type { RoleContent, RoleTemplate, TeamInput } from "../../types";
import { emptyRole, inputOf, RoleFields } from "./RoleControls";

type FormProps = { busy: boolean; onCancel: () => void };

export function TeamForm({ team, busy, onCancel, onSave }: FormProps & {
  team?: TeamInput; onSave: (input: TeamInput) => void;
}) {
  const id = useId();
  const [input, setInput] = useState(team ?? { name: "", description: "", guidelines: "" });
  return <form className="team-role-form" onSubmit={event => {
    event.preventDefault();
    if (input.name.trim()) onSave({ name: input.name, description: input.description, guidelines: input.guidelines });
  }}>
    <label className="label bold" htmlFor={`${id}-name`}>团队名称</label>
    <input className="input" id={`${id}-name`} autoFocus required disabled={busy} value={input.name}
      onChange={event => setInput({ ...input, name: event.target.value })} />
    <label className="label bold" htmlFor={`${id}-description`}>团队目标（可选）</label>
    <textarea className="input textarea" id={`${id}-description`} rows={3} disabled={busy} value={input.description}
      onChange={event => setInput({ ...input, description: event.target.value })} />
    <label className="label bold" htmlFor={`${id}-guidelines`}>协作约定（可选）</label>
    <textarea className="input textarea" id={`${id}-guidelines`} rows={5} disabled={busy} value={input.guidelines}
      onChange={event => setInput({ ...input, guidelines: event.target.value })} />
    <DialogActions>
      <button type="button" className="btn" disabled={busy} onClick={onCancel}>取消</button>
      <button type="submit" className="btn primary" disabled={busy || !input.name.trim()}>保存团队</button>
    </DialogActions>
  </form>;
}

export function TemplateForm({ template, initialContent, busy, onCancel, onSave }: FormProps & {
  template?: RoleTemplate; initialContent?: RoleContent;
  onSave: (input: { template_name: string; content: RoleContent }) => void;
}) {
  const id = useId();
  const source = template ?? initialContent;
  const [name, setName] = useState(template?.template_name ?? initialContent?.name ?? "");
  const [content, setContent] = useState(source ? inputOf(source) : emptyRole);
  return <form className="team-role-form" onSubmit={event => {
    event.preventDefault();
    if (name.trim() && content.name.trim()) onSave({ template_name: name, content });
  }}>
    <label className="label bold" htmlFor={id}>模板名称</label>
    <input type="text" className="input" id={id} value={name} disabled={busy}
      onChange={event => setName(event.target.value)} data-dialog-autofocus required />
    <RoleFields value={content} disabled={busy} defaultName onChange={setContent} />
    <DialogActions>
      <button type="button" className="btn" disabled={busy} onClick={onCancel}>取消</button>
      <button type="submit" className="btn primary" disabled={busy || !name.trim() || !content.name.trim()}>保存模板</button>
    </DialogActions>
  </form>;
}
