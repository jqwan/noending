import { useId, useState } from "react";
import { api } from "../../api";
import { ActionDialog, ReadFailure } from "../../components/ActionDialog";
import { SearchField } from "../../components/BoardToolbar";
import { DetailList, DetailLoading } from "../../components/DetailSection";
import DialogActions from "../../components/DialogActions";
import Icon from "../../components/Icon";
import { showToast } from "../../components/Toast";
import { useResourceRead } from "../../hooks/useResourceRead";
import type { CustomTeamPositionKind, RoleContent, RoleTemplate, TeamEdit, TeamPosition, TeamPositionKind } from "../../types";
import { ContentPreview, emptyRole, inputOf, RoleFields, TemplatePicker, versionOf } from "./RoleControls";
import { TemplateForm } from "./TeamForms";
import { rememberRoleTemplate, rememberTeam, teamAgentsResource } from "./teamResources";

export type PositionAction =
  | { mode: "create" | "pick-template"; kind: CustomTeamPositionKind; template?: RoleTemplate }
  | { mode: "edit" | "members" | "delete" | "restore"; position: TeamPosition };

export function isCustomPosition(kind: TeamPositionKind): kind is CustomTeamPositionKind {
  return kind === "office" || kind === "specialist";
}

export function isSinglePosition(kind: TeamPositionKind) {
  return !isCustomPosition(kind);
}

export function usePositionDialog() {
  const [action, setAction] = useState<(PositionAction & { version: ReturnType<typeof versionOf> }) | null>(null);
  return {
    dialog: action && <PositionDialogs key={action.version.id} action={action}
      onChange={next => setAction({ ...next, version: action.version })} onClose={() => setAction(null)} />,
    open: (team: ReturnType<typeof versionOf>, next: PositionAction) => setAction({ ...next, version: versionOf(team) }),
  };
}

function PositionDialogs({ action, onChange, onClose }: {
  action: PositionAction & { version: ReturnType<typeof versionOf> };
  onChange: (action: PositionAction) => void;
  onClose: () => void;
}) {
  const [templateDraft, setTemplateDraft] = useState<RoleContent | null>(null);
  if (action.mode === "pick-template") return <TemplatePicker onClose={onClose}
    onPick={template => onChange({ mode: "create", kind: action.kind, template })} />;

  const titles = { create: "新建职位", edit: "编辑职位", members: "分配智能体", delete: "删除职位？", restore: "从模板恢复" };
  return <>
    <ActionDialog key={action.mode} wide={action.mode === "edit" || action.mode === "create" || action.mode === "restore"}
      title={action.mode === "create" ? (action.kind === "office" ? "新建总务处职位" : "新建专项组职位") : titles[action.mode]} onClose={onClose}>
      {({ busy, onCancel, run }) => {
        const save = (edit: TeamEdit) => run(async () => rememberTeam(await api.changeTeam(action.version, edit)));
        if ("kind" in action) return <PositionForm template={action.template} busy={busy} onCancel={onCancel}
          onSave={input => save({ action: "create_position", kind: action.kind, input, template: action.template ? versionOf(action.template) : null })} />;

        const { position } = action;
        switch (action.mode) {
          case "edit":
            return <PositionForm position={position} busy={busy} onCancel={onCancel}
              onSave={input => save({ action: "update_position", position_id: position.id, input })}
              onAddTemplate={setTemplateDraft}
              onRestore={() => onChange({ mode: "restore", position })}
              onDelete={() => onChange({ mode: "delete", position })} />;
          case "members":
            return <MembersForm position={position} busy={busy} onCancel={onCancel}
              onSave={members => save({ action: "set_members", position_id: position.id, members })} />;
          case "delete":
            return <><p>删除「{position.name}」会移除此职位的任命。</p>
              <DialogActions>
                <button className="btn" type="button" disabled={busy} onClick={onCancel}>取消</button>
                <button className="btn danger" type="button" disabled={busy}
                  onClick={() => save({ action: "delete_position", position_id: position.id })}>确认删除职位</button>
              </DialogActions></>;
          case "restore": {
            const template = position.template;
            return template && <>
              <p>将「{template.template_name}」的简介和提示词应用到此职位，保留职位名称和任命。</p>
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

function PositionForm({ position, template, busy, onCancel, onSave, onAddTemplate, onRestore, onDelete }: {
  position?: TeamPosition; template?: RoleTemplate; busy: boolean; onCancel: () => void; onSave: (input: RoleContent) => void;
  onAddTemplate?: (input: RoleContent) => void; onRestore?: () => void; onDelete?: () => void;
}) {
  const source = position ?? template;
  const [input, setInput] = useState(source ? inputOf(source) : emptyRole);
  return <form className="team-role-form" onSubmit={event => {
    event.preventDefault();
    if (input.name.trim()) onSave(input);
  }}>
    {template && <p className="muted small">来源模板 · {template.template_name}</p>}
    <RoleFields value={input} disabled={busy} onChange={setInput} readOnlyName={position && !isCustomPosition(position.kind)} />
    {position && isCustomPosition(position.kind) && <div className="agent-editor-actions">
      {position.template && <button type="button" className="btn ghost icon-button small" disabled={busy}
        aria-label="从模板恢复" title="从模板恢复" onClick={onRestore}><Icon name="undo" /></button>}
      <button type="button" className="btn ghost icon-button small danger" disabled={busy}
        aria-label="删除职位" title="删除职位" onClick={onDelete}><Icon name="trash" /></button>
    </div>}
    <DialogActions>
      {onAddTemplate && <button type="button" className="btn" disabled={busy || !input.name.trim()}
        onClick={() => onAddTemplate(input)}>添加为职位模板</button>}
      <button type="button" className="btn" disabled={busy} onClick={onCancel}>取消</button>
      <button type="submit" className="btn primary" disabled={busy || !input.name.trim()}>保存职位</button>
    </DialogActions>
  </form>;
}

function MembersForm({ position, busy, onCancel, onSave }: {
  position: TeamPosition; busy: boolean; onCancel: () => void; onSave: (members: string[]) => void;
}) {
  const { value: agents, error, retry } = useResourceRead(teamAgentsResource, "agents");
  const single = isSinglePosition(position.kind);
  const radioGroup = useId();
  const [members, setMembers] = useState(new Set(single ? position.members.slice(0, 1) : position.members));
  const [query, setQuery] = useState("");
  const term = query.trim().toLocaleLowerCase();
  const options = (agents ?? []).filter(agent => !agent.archived || position.members.includes(agent.id))
    .map(agent => ({ id: agent.id, name: agent.name, archived: agent.archived }));
  if (agents) options.push(...position.members.filter(id => !agents.some(agent => agent.id === id))
    .map(id => ({ id, name: `不可用的智能体 · ${id.slice(0, 8)}`, archived: false })));
  const counts = new Map<string, number>();
  for (const agent of options) counts.set(agent.name, (counts.get(agent.name) ?? 0) + 1);
  const visible = options.filter(agent => agent.name.toLocaleLowerCase().includes(term) || agent.id.toLocaleLowerCase().includes(term));
  return <>
    <div className="ui-form">
      <div className="member-selection-heading">
        <strong>{position.name}</strong>
        {agents && <span className="small muted" role="status">{members.size ? `已选 ${members.size} 位智能体` : "职位空缺"}</span>}
      </div>
      {error && <ReadFailure message={`读取智能体失败。${error}`} retry={retry} />}
      {!agents && !error && <DetailLoading>正在读取智能体…</DetailLoading>}
      {agents && <>
        <SearchField label="搜索智能体" placeholder="按名称或 ID 搜索智能体" value={query} onChange={setQuery} disabled={busy} dialogAutoFocus />
        <DetailList label="可选智能体">
          {single && <label className="team-role-option member-selection-option">
            <input type="radio" name={radioGroup} disabled={busy} checked={!members.size}
              onChange={() => setMembers(new Set())} />
            <span>空缺</span>
          </label>}
          {visible.map(agent => <label key={agent.id} className="team-role-option member-selection-option">
            <input type={single ? "radio" : "checkbox"} name={single ? radioGroup : undefined} disabled={busy}
              checked={members.has(agent.id)} onChange={event => {
                if (single) {
                  setMembers(new Set([agent.id]));
                } else {
                  const next = new Set(members);
                  if (event.target.checked) next.add(agent.id);
                  else next.delete(agent.id);
                  setMembers(next);
                }
              }} />
            <Icon name="spark" /><span>{agent.name}{(counts.get(agent.name) ?? 0) > 1 && ` · ${agent.id.slice(0, 8)}`}{agent.archived && "（已归档）"}</span>
          </label>)}
        </DetailList>
        {!visible.length && <p className="detail-empty">{term ? "没有匹配的智能体。" : "当前没有可分配的智能体。"}</p>}
      </>}
    </div>
    <DialogActions>
      <button type="button" className="btn" disabled={busy} onClick={onCancel}>取消</button>
      <button type="button" className="btn primary" disabled={busy || !agents} onClick={() => onSave([...members])}>保存任命</button>
    </DialogActions>
  </>;
}
