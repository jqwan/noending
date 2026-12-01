import { useId, useRef, useState, type ReactNode } from "react";
import { Modal } from "../../components/common";
import DialogActions from "../../components/DialogActions";
import Notice from "../../components/Notice";
import type { AgentRoleInput, RoleTemplate, TeamInput } from "../../types";
import { emptyRole, inputOf, RoleFields } from "../agents/AgentRoles";

type FormProps = { busy: boolean; onCancel: () => void };

export function TeamForm({ team, busy, onCancel, onSave }: FormProps & {
  team?: TeamInput; onSave: (input: TeamInput) => void;
}) {
  const id = useId();
  const [input, setInput] = useState(team ?? { name: "", description: "", guidelines: "" });
  return <form className="agent-role-form" onSubmit={event => {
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

export function TemplateForm({ template, busy, onCancel, onSave }: FormProps & {
  template?: RoleTemplate; onSave: (input: { template_name: string; content: AgentRoleInput }) => void;
}) {
  const id = useId();
  const [name, setName] = useState(template?.template_name ?? "");
  const [content, setContent] = useState(template ? inputOf(template) : emptyRole);
  return <form className="agent-role-form" onSubmit={event => {
    event.preventDefault();
    if (name.trim() && content.name.trim()) onSave({ template_name: name, content });
  }}>
    <label className="label bold" htmlFor={id}>模板名称</label>
    <input type="text" className="input" id={id} value={name} disabled={busy}
      onChange={event => setName(event.target.value)} autoFocus required />
    <RoleFields value={content} disabled={busy} defaultName onChange={setContent} />
    <DialogActions>
      <button type="button" className="btn" disabled={busy} onClick={onCancel}>取消</button>
      <button type="submit" className="btn primary" disabled={busy || !name.trim() || !content.name.trim()}>保存模板</button>
    </DialogActions>
  </form>;
}

export function TeamActionDialog({ title, wide, onClose, children }: {
  title: string; wide?: boolean; onClose: () => void;
  children: (state: FormProps & { run: (action: () => Promise<void>) => void }) => ReactNode;
}) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const pending = useRef(false);
  const onCancel = () => { if (!pending.current) onClose(); };
  async function run(action: () => Promise<void>) {
    if (pending.current) return;
    pending.current = true;
    setBusy(true);
    setError("");
    try {
      await action();
      onClose();
    } catch (failure) {
      setError(String(failure));
    } finally {
      pending.current = false;
      setBusy(false);
    }
  }
  return <Modal title={title} wide={wide} onClose={onCancel}>
    {error && <Notice tone="error">{error}</Notice>}
    {children({ busy, onCancel, run })}
  </Modal>;
}

export function ReadFailure({ message, retry }: { message: string; retry: () => void }) {
  return <Notice tone="error">{message} <button type="button" className="btn small" onClick={retry}>重试读取</button></Notice>;
}
