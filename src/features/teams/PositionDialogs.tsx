import { useState } from "react";
import { api } from "../../api";
import { ActionDialog } from "../../components/ActionDialog";
import DialogActions from "../../components/DialogActions";
import Icon from "../../components/Icon";
import { showToast } from "../../components/Toast";
import type { CustomTeamPositionKind, RoleContent, RoleTemplate, Team, TeamEdit, TeamPosition, TeamPositionKind } from "../../types";
import { VaultPermissionField } from "../projects/ProjectPermissions";
import { AppointmentDialog, type AppointmentAction } from "./AppointmentDialogs";
import { positionLabel } from "./positionRules";
import { ContentPreview, emptyRole, inputOf, RoleFields, TemplatePicker, versionOf } from "./RoleControls";
import { TemplateForm } from "./TeamForms";
import { rememberRoleTemplate, rememberTeam } from "./teamResources";

type RoleAction =
  | { mode: "create" | "pick-template"; kind: CustomTeamPositionKind; template?: RoleTemplate }
  | { mode: "edit" | "delete" | "restore" | "permissions"; position: TeamPosition };

export type PositionAction = RoleAction | AppointmentAction;

export function isCustomPosition(kind: TeamPositionKind): kind is CustomTeamPositionKind {
  return kind === "office" || kind === "specialist";
}

export function usePositionDialog() {
  const [draft, setDraft] = useState<{ team: Team; action: PositionAction } | null>(null);
  const close = () => setDraft(null);
  const action = draft?.action;
  let dialog = null;
  if (draft && action) {
    if (action.mode === "appoint" || action.mode === "dismiss" || action.mode === "transfer") {
      dialog = <AppointmentDialog team={draft.team} action={action} onClose={close} />;
    } else {
      dialog = <PositionDialogs action={action} version={versionOf(draft.team)}
        onChange={next => setDraft({ ...draft, action: next })} onClose={close} />;
    }
  }
  return {
    dialog,
    open: (team: Team, next: PositionAction) => setDraft({ team, action: next }),
  };
}

function PositionDialogs({ action, version, onChange, onClose }: {
  action: RoleAction;
  version: ReturnType<typeof versionOf>;
  onChange: (action: RoleAction) => void;
  onClose: () => void;
}) {
  const [templateDraft, setTemplateDraft] = useState<RoleContent | null>(null);
  if (action.mode === "pick-template") return <TemplatePicker onClose={onClose}
    onPick={template => onChange({ mode: "create", kind: action.kind, template })} />;

  const titles = { create: "新建职位", edit: "编辑职位", delete: "删除职位？", restore: "从模板恢复", permissions: "权限配置" };
  return <>
    <ActionDialog key={action.mode} wide={action.mode === "edit" || action.mode === "create" || action.mode === "restore"}
      title={action.mode === "create" ? (action.kind === "office" ? "新建总务处职位" : "新建专项组职位") : titles[action.mode]} onClose={onClose}>
      {({ busy, onCancel, run }) => {
        const save = (edit: TeamEdit) => run(async () => rememberTeam(await api.changeTeam(version, edit)));
        if ("kind" in action) return <PositionForm template={action.template} busy={busy} onCancel={onCancel}
          onSave={input => save({ action: "create_position", kind: action.kind, input, template: action.template ? versionOf(action.template) : null })} />;

        const { position } = action;
        switch (action.mode) {
          case "permissions":
            return <PositionPermissions position={position} busy={busy} onCancel={onCancel}
              onSave={vault => save({ action: "set_position_permissions", position_id: position.id, file_permissions: { vault } })} />;
          case "edit":
            return <PositionForm position={position} busy={busy} onCancel={onCancel}
              onSave={input => save({ action: "update_position", position_id: position.id, input })}
              onPermissions={() => onChange({ mode: "permissions", position })}
              onAddTemplate={setTemplateDraft}
              onRestore={() => onChange({ mode: "restore", position })}
              onDelete={() => onChange({ mode: "delete", position })} />;
          case "delete":
            return <><p>将从团队移除空缺职位「{position.name}」。</p>
              <DialogActions>
                <button className="btn" type="button" disabled={busy} onClick={onCancel}>取消</button>
                <button className="btn danger" type="button" disabled={busy}
                  onClick={() => save({ action: "delete_position", position_id: position.id })}>确认删除职位</button>
              </DialogActions></>;
          case "restore": {
            const template = position.template;
            return template && <>
              <p>将「{template.template_name}」的简介和提示词应用到此职位，保留职位名称、任命和档案权限。</p>
              <ContentPreview current={position} next={template} />
              <DialogActions>
                <button className="btn" type="button" disabled={busy} onClick={onCancel}>取消</button>
                <button className="btn primary" type="button" disabled={busy}
                  onClick={() => save({ action: "restore_position", position_id: position.id, template: versionOf(template) })}>确认恢复</button>
              </DialogActions>
            </>;
          }
        }
      }}
    </ActionDialog>
    {templateDraft && <ActionDialog wide title="添加为职位模板" onClose={() => setTemplateDraft(null)}>
      {({ busy, onCancel, run }) => <TemplateForm initialContent={templateDraft} busy={busy} onCancel={onCancel}
        onSave={input => run(async () => {
          const template = await api.saveRoleTemplate(input);
          rememberRoleTemplate(template);
          showToast(`已添加职位模板「${template.template_name}」`);
        })} />}
    </ActionDialog>}
  </>;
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

function PositionForm({ position, template, busy, onCancel, onSave, onPermissions, onAddTemplate, onRestore, onDelete }: {
  position?: TeamPosition; template?: RoleTemplate; busy: boolean; onCancel: () => void; onSave: (input: RoleContent) => void;
  onPermissions?: () => void; onAddTemplate?: (input: RoleContent) => void; onRestore?: () => void; onDelete?: () => void;
}) {
  const source = position ?? template;
  const [input, setInput] = useState(source ? inputOf(source) : emptyRole);
  const canDelete = position && !position.members.length;
  const dirty = position && (input.name !== position.name || input.description !== position.description || input.prompt !== position.prompt);
  return <form className="team-role-form" onSubmit={event => {
    event.preventDefault();
    if (input.name.trim()) onSave(input);
  }}>
    {template && <p className="muted small">来源模板 · {template.template_name}</p>}
    <RoleFields value={input} disabled={busy} onChange={setInput} readOnlyName={position && !isCustomPosition(position.kind)} />
    {position && <div className="agent-editor-actions">
      <button type="button" className="btn ghost small dialog-actions-leading" aria-haspopup="dialog"
        title={dirty ? "请先保存或取消职位修改" : "权限配置"} disabled={busy || dirty} onClick={onPermissions}>
        <Icon name={position.file_permissions?.vault ? "shieldCheck" : "shield"} />
        档案权限 · {position.file_permissions?.vault ? "已开启" : "未开启"}
      </button>
      {isCustomPosition(position.kind) && <>
        {position.template && <button type="button" className="btn ghost icon-button small" disabled={busy}
          aria-label="从模板恢复" title="从模板恢复" onClick={onRestore}><Icon name="undo" /></button>}
        <button type="button" className="btn ghost icon-button small danger" disabled={busy || !canDelete}
          aria-label="删除职位" title={canDelete ? "删除职位" : "先罢免现任"} onClick={onDelete}><Icon name="trash" /></button>
      </>}
    </div>}
    <DialogActions>
      {onAddTemplate && <button type="button" className="btn" disabled={busy || !input.name.trim()}
        onClick={() => onAddTemplate(input)}>添加为职位模板</button>}
      <button type="button" className="btn" disabled={busy} onClick={onCancel}>取消</button>
      <button type="submit" className="btn primary" disabled={busy || !input.name.trim()}>保存职位</button>
    </DialogActions>
  </form>;
}
