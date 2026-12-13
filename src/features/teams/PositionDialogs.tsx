import { useId, useState } from "react";
import { api } from "../../api";
import { ActionDialog } from "../../components/ActionDialog";
import DialogActions from "../../components/DialogActions";
import Icon from "../../components/Icon";
import type { RoleContent, Team, TeamEdit, TeamPosition } from "../../types";
import { VaultPermissionField } from "../projects/ProjectPermissions";
import { AppointmentDialog, type AppointmentAction } from "./AppointmentDialogs";
import { positionLabel } from "./positionRules";
import { versionOf } from "./RoleControls";
import { rememberTeam } from "./teamResources";

export type PositionAction = AppointmentAction
  | { mode: "edit"; position: TeamPosition }
  | { mode: "permissions"; position: TeamPosition };

export function usePositionDialog() {
  const [draft, setDraft] = useState<{ team: Team; action: PositionAction } | null>(null);
  const close = () => setDraft(null);
  function open(team: Team, action: PositionAction) { setDraft({ team, action }); }
  let dialog = null;
  if (draft) {
    const { team, action } = draft;
    if (action.mode === "edit" || action.mode === "permissions") {
      const { position } = action;
      const editing = action.mode === "edit";
      dialog = <ActionDialog key={action.mode} title={editing ? "编辑职位" : "权限配置"} onClose={close}>
        {({ busy, onCancel, run }) => {
          const save = (edit: TeamEdit) => run(async () => rememberTeam(await api.changeTeam(versionOf(team), edit)));
          return editing ? <PositionForm position={position} busy={busy} onCancel={onCancel}
            onSave={input => save({ action: "update_position", position_id: position.id, input })}
            onPermissions={() => open(team, { mode: "permissions", position })} />
            : <PositionPermissions position={position} busy={busy} onCancel={onCancel}
              onSave={vault => save({ action: "set_position_permissions", position_id: position.id, file_permissions: { vault } })} />;
        }}
      </ActionDialog>;
    } else {
      dialog = <AppointmentDialog team={team} action={action} onClose={close} />;
    }
  }
  return { dialog, open };
}

function PositionPermissions({ position, busy, onCancel, onSave }: {
  position: TeamPosition; busy: boolean; onCancel: () => void; onSave: (vault: boolean) => void;
}) {
  const initial = position.file_permissions?.vault ?? false;
  const [checked, setChecked] = useState(initial);
  return <>
    <div className="dialog-picker position-permissions">
      <strong>{positionLabel(position)}</strong>
      <VaultPermissionField scope="position" busy={busy} initial={initial} checked={checked} onChange={setChecked} />
    </div>
    <DialogActions>
      <button type="button" className="btn" disabled={busy} onClick={onCancel}>取消</button>
      <button type="button" className="btn primary" disabled={busy || initial === checked}
        onClick={() => onSave(checked)}>{busy ? "正在保存…" : "保存权限"}</button>
    </DialogActions>
  </>;
}

function PositionForm({ position, busy, onCancel, onSave, onPermissions }: {
  position: TeamPosition; busy: boolean; onCancel: () => void; onSave: (input: RoleContent) => void;
  onPermissions: () => void;
}) {
  const id = useId();
  const [description, setDescription] = useState(position.description);
  const [prompt, setPrompt] = useState(position.prompt);
  const dirty = description !== position.description || prompt !== position.prompt;
  return <form className="team-role-form" onSubmit={event => {
    event.preventDefault();
    if (!busy && dirty) onSave({ name: position.name, description, prompt });
  }}>
    <label htmlFor={`${id}-name`} className="label bold">职位名称</label>
    <input id={`${id}-name`} type="text" className="input" readOnly value={position.name} />
    <label htmlFor={`${id}-description`} className="label bold">简介（可选）</label>
    <input id={`${id}-description`} type="text" className="input" data-dialog-autofocus disabled={busy}
      value={description} onChange={event => setDescription(event.target.value)} />
    <label htmlFor={`${id}-prompt`} className="label bold">职位提示词（可选）</label>
    <textarea id={`${id}-prompt`} className="input textarea" rows={6} disabled={busy} value={prompt}
      placeholder="支持 Markdown，可写明职责和交付要求。" onChange={event => setPrompt(event.target.value)} />
    <DialogActions>
      <button type="button" className="btn ghost small dialog-actions-leading" aria-haspopup="dialog"
        title={dirty ? "请先保存或取消职位修改" : "权限配置"} disabled={busy || dirty} onClick={onPermissions}>
        <Icon name={position.file_permissions?.vault ? "shieldCheck" : "shield"} />
        档案权限 · {position.file_permissions?.vault ? "已开启" : "未开启"}
      </button>
      <button type="button" className="btn" disabled={busy} onClick={onCancel}>取消</button>
      <button type="submit" className="btn primary" disabled={busy || !dirty}>保存职位</button>
    </DialogActions>
  </form>;
}
