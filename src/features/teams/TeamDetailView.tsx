import { useState } from "react";
import { api } from "../../api";
import { invalidateTargets } from "../../app/removedTargets";
import type { Route } from "../../app/routes";
import { Field, useRefreshSignal } from "../../components/common";
import { DetailLayout, DetailPanelProvider } from "../../components/DetailLayout";
import { DetailContent, DetailFields, DetailList, DetailListRow, DetailLoading, DetailSection } from "../../components/DetailSection";
import { SearchField } from "../../components/BoardToolbar";
import DialogActions from "../../components/DialogActions";
import Icon from "../../components/Icon";
import { showToast } from "../../components/Toast";
import PageHeader from "../../layout/PageHeader";
import ProjectPickerModal from "../projects/ProjectPickerModal";
import type { RoleContent, RoleVersion, RoleTemplate, TeamAgent, TeamEdit, TeamPosition } from "../../types";
import { ContentPreview, emptyRole, inputOf, RoleFields, RoleListRow, TemplatePicker, versionOf } from "./RoleControls";
import { PromptContent } from "./TeamPrompt";
import { TeamForm, TemplateForm } from "./TeamForms";
import { ReadFailure, ActionDialog } from "../../components/ActionDialog";
import { forgetTeam, rememberRoleTemplate, rememberTeam, teamAgentsResource, teamProjectCardsResource, teamResource } from "./teamResources";
import { useResourceRead } from "../../hooks/useResourceRead";

type TeamDialogView =
  | { mode: "edit-team" | "delete-team" | "pick-template" }
  | { mode: "projects"; projectIds: string[] }
  | { mode: "edit-position"; position?: TeamPosition; template?: RoleTemplate }
  | { mode: "members" | "delete-position" | "restore-position"; position: TeamPosition };
type TeamDialog = TeamDialogView & { version: RoleVersion };

const dialogTitles = {
  "edit-team": "编辑团队",
  "delete-team": "删除团队？",
  "pick-template": "从模板添加职位",
  "edit-position": "编辑职位",
  members: "分配智能体",
  "delete-position": "删除职位？",
  "restore-position": "从模板恢复",
};

export default function TeamDetailView({ teamId, initialTitle, navigate }: {
  teamId: string; initialTitle?: string; navigate: (route: Route) => void;
}) {
  const { value: team, error, retry } = useResourceRead(teamResource, teamId);
  useRefreshSignal(retry);
  const agents = useResourceRead(teamAgentsResource, "agents");
  const [dialog, setDialog] = useState<TeamDialog | null>(null);
  const [templateDraft, setTemplateDraft] = useState<RoleContent | null>(null);
  const memberRoles = new Map<string, string[]>();
  for (const position of team?.positions ?? []) {
    for (const id of position.members) {
      const roles = memberRoles.get(id) ?? [];
      roles.push(position.name);
      memberRoles.set(id, roles);
    }
  }
  const agentsById = new Map((agents.value ?? []).map(agent => [agent.id, agent]));
  const displayName = (id: string) => agentsById.get(id)?.name ?? `不可用的智能体 · ${id.slice(0, 8)}`;
  const close = () => {
    setDialog(null);
    setTemplateDraft(null);
  };
  const open = (view: TeamDialogView) => {
    if (team) setDialog({ ...view, version: dialog?.version ?? versionOf(team) });
  };
  const board = { view: "team-roles" } as const;

  return <DetailPanelProvider kind="team"><div className="main detail-page">
    <PageHeader title={team?.name ?? initialTitle ?? "团队"} icon={<Icon name="team" />} actions={team && <>
      <button type="button" className="btn ghost icon-button" aria-label="刷新团队" title="刷新团队" onClick={() => {
        retry();
        agents.retry();
      }}><Icon name="refresh" /></button>
      <button type="button" className="btn ghost icon-button" aria-label="编辑团队" title="编辑团队"
        onClick={() => open({ mode: "edit-team" })}><Icon name="edit" /></button>
      <button type="button" className="btn ghost icon-button danger" aria-label="删除团队" title="删除团队"
        onClick={() => open({ mode: "delete-team" })}><Icon name="trash" /></button>
    </>} />
    {error && <ReadFailure message={`读取团队失败。${error}`} retry={retry} />}
    {team === undefined && !error && <DetailLoading>正在读取团队…</DetailLoading>}
    {team === null && <p className="detail-empty">此团队已移除。</p>}
    {team && <DetailLayout panel={<>
      <DetailSection sectionId="properties" label="属性" title={<><Icon name="info" />属性</>}>
        <DetailFields>
          <Field label="团队名称"><span>{team.name}</span></Field>
          <Field label="职位"><span>{team.positions.length} 个</span></Field>
          <Field label="空缺"><span>{team.positions.filter(position => !position.members.length).length} 个</span></Field>
          <Field label="团队 ID" copyValue={team.id} copyTitle="复制团队 ID"><span className="mono">{team.id}</span></Field>
        </DetailFields>
      </DetailSection>
      <DetailSection sectionId="projects" label="关联项目" title={<><Icon name="project" /><span>关联项目（{team.project_ids.length}）</span></>}
        actions={<button type="button" className="btn ghost icon-button small" aria-label="编辑关联项目" title="编辑关联项目"
          onClick={() => open({ mode: "projects", projectIds: team.project_ids })}><Icon name="edit" /></button>}>
        {team.project_ids.length ? <TeamProjects projectIds={team.project_ids} navigate={navigate} />
          : <p className="detail-empty">尚未关联项目。</p>}
      </DetailSection>
      <DetailSection sectionId="members" label="成员" title={<><Icon name="team" /><span>成员（{memberRoles.size}）</span></>}>
        {agents.error && <ReadFailure message={`读取智能体失败。${agents.error}`} retry={agents.retry} />}
        {memberRoles.size > 0 ? <DetailList label="团队成员">
          {[...memberRoles].map(([id, positions]) => {
            const agent = agentsById.get(id);
            return <DetailListRow key={id} icon={<Icon name="spark" />}
              title={agents.value ? displayName(id) : id.slice(0, 8)} description={positions.join("、")}
              meta={agent?.archived && <span className="badge warn">已归档</span>}
              onOpen={agent && (() => navigate({
                view: "project", projectId: agent.project_id, initialTitle: agent.name, entry: "agent", fromAgents: true,
              }))} />;
          })}
        </DetailList> : <p className="detail-empty">还没有成员。可以在职位内分配智能体。</p>}
      </DetailSection>
    </>}>
      <DetailSection sectionId="overview" label="团队概况" title={<><Icon name="info" />团队概况</>}>
        {team.description ? <DetailContent label="团队目标"><p className="detail-description">{team.description}</p></DetailContent>
          : <p className="detail-empty">尚未填写团队目标。</p>}
      </DetailSection>
      <DetailSection sectionId="positions" label="团队职位"
        title={<><Icon name="file" /><span>{team.positions.length ? `职位（${team.positions.length}）` : "职位"}</span></>} actions={<>
        <button type="button" className="btn ghost icon-button small" aria-label="从模板添加职位" title="从模板添加职位"
          onClick={() => open({ mode: "pick-template" })}><Icon name="adopt" /></button>
        <button type="button" className="btn ghost icon-button small" aria-label="新建职位" title="新建职位"
          onClick={() => open({ mode: "edit-position" })}><Icon name="plus" /></button>
      </>}>
        {team.positions.length ? <DetailList label="团队职位列表" compact>
          {team.positions.map(position => {
            const members = agents.value ? position.members.map(displayName).join("、") : `${position.members.length} 名成员`;
            return <RoleListRow key={position.id} role={position}
              meta={position.members.length ? <span className="truncate" title={members}>{members}</span> : <span className="badge warn">空缺</span>}
              actions={<button type="button" className="btn ghost icon-button small" aria-label={`分配智能体到 ${position.name}`} title="分配智能体"
                onClick={() => open({ mode: "members", position })}><Icon name="userPlus" /></button>}
              onEdit={() => open({ mode: "edit-position", position })}
              onOpenTemplate={template => navigate({ view: "role-template", templateId: template.id, initialTitle: template.template_name })} />;
          })}
        </DetailList> : <p className="detail-empty">尚未设立职位。</p>}
      </DetailSection>
      <DetailSection sectionId="guidelines" label="协作约定" title={<><Icon name="chatLines" />协作约定</>}>
        {team.guidelines.trim() ? <PromptContent label="协作约定内容" text={team.guidelines} />
          : <p className="detail-empty">尚未填写协作约定。</p>}
      </DetailSection>
    </DetailLayout>}
    {dialog?.mode === "projects" && <ProjectPickerModal title="编辑关联项目" initialSelectedIds={dialog.projectIds}
      allowCreate={false} onClose={close} onConfirm={async projectIds => {
        rememberTeam(await api.changeTeam(dialog.version, { action: "set_projects", project_ids: projectIds }));
      }} />}
    {team && dialog?.mode === "pick-template" && <TemplatePicker onClose={close}
      onPick={template => open({ mode: "edit-position", template })} />}
    {team && dialog && dialog.mode !== "pick-template" && dialog.mode !== "projects" && <ActionDialog key={dialog.mode}
      wide={dialog.mode === "edit-position" || dialog.mode === "restore-position"}
      title={dialog.mode === "edit-position" && !dialog.position ? "新建职位" : dialogTitles[dialog.mode]} onClose={close}>
      {({ busy, onCancel, run }) => {
        const save = (edit: TeamEdit) => void run(async () => {
          rememberTeam(await api.changeTeam(dialog.version, edit));
        });
        switch (dialog.mode) {
          case "edit-team":
            return <TeamForm team={team} busy={busy} onCancel={onCancel} onSave={input => save({ action: "update", input })} />;
          case "delete-team":
            return <>
              <p>删除「{team.name}」会同时移除团队内的职位和任命。</p>
              <Confirmation label="确认删除团队" danger busy={busy} onCancel={onCancel} onConfirm={() => void run(async () => {
                await api.deleteTeam(dialog.version);
                forgetTeam(team.id);
                invalidateTargets({ teamIds: [team.id], replacement: board });
              })} />
            </>;
          case "edit-position":
            return <PositionForm position={dialog.position} template={dialog.template} busy={busy} onCancel={onCancel}
              onAddTemplate={setTemplateDraft}
              onRestore={position => open({ mode: "restore-position", position })}
              onDelete={position => open({ mode: "delete-position", position })}
              onSave={input => save(dialog.position
                ? { action: "update_position", position_id: dialog.position.id, input }
                : { action: "create_position", input, template: dialog.template ? versionOf(dialog.template) : null })} />;
          case "members":
            return <MembersForm position={dialog.position} agents={agents.value} error={agents.error} retry={agents.retry}
              busy={busy} onCancel={onCancel}
              onSave={members => save({ action: "set_members", position_id: dialog.position.id, members })} />;
          case "delete-position":
            return <>
              <p>删除「{dialog.position.name}」会移除此职位及其所有任命。</p>
              <Confirmation label="确认删除职位" danger busy={busy} onCancel={onCancel}
                onConfirm={() => save({ action: "delete_position", position_id: dialog.position.id })} />
            </>;
          case "restore-position": {
            const template = dialog.position.template;
            return template && <>
              <p>将「{template.template_name}」的简介和提示词应用到此职位，保留职位名称和任命。</p>
              <ContentPreview current={dialog.position} next={template} />
              <Confirmation label="确认恢复" busy={busy} onCancel={onCancel}
                onConfirm={() => save({ action: "restore_position", position_id: dialog.position.id, template: versionOf(template) })} />
            </>;
          }
        }
      }}
    </ActionDialog>}
    {templateDraft && <ActionDialog wide title="添加为职位模板" onClose={() => setTemplateDraft(null)}>
      {({ busy, onCancel, run }) => <TemplateForm initialContent={templateDraft} busy={busy} onCancel={onCancel}
        onSave={input => void run(async () => {
          const template = await api.saveRoleTemplate(input);
          rememberRoleTemplate(template);
          showToast(`已添加职位模板「${template.template_name}」`);
        })} />}
    </ActionDialog>}
  </div></DetailPanelProvider>;
}

function TeamProjects({ projectIds, navigate }: { projectIds: string[]; navigate: (route: Route) => void }) {
  const { value, error, retry } = useResourceRead(teamProjectCardsResource, "projects");
  useRefreshSignal(retry);
  if (error && !value) return <ReadFailure message={`读取项目失败。${error}`} retry={retry} />;
  if (!value) return <DetailLoading>正在读取项目…</DetailLoading>;
  const projects = new Map(value.map(project => [project.id, project]));
  return <DetailList label="关联项目列表">
    {projectIds.map(id => {
      const project = projects.get(id);
      const available = project && !project.is_agent;
      return <DetailListRow key={id} icon={<Icon name="project" />}
        title={project?.name ?? `已移除的项目 · ${id.slice(0, 8)}`}
        meta={available ? project.visibility === "archived" && <span className="badge">已归档</span>
          : <span className="badge warn">不可用</span>}
        onOpen={available ? () => navigate({ view: "project", projectId: id, initialTitle: project.name }) : undefined} />;
    })}
  </DetailList>;
}

function PositionForm({ position, template, busy, onCancel, onSave, onAddTemplate, onRestore, onDelete }: {
  position?: TeamPosition; template?: RoleTemplate; busy: boolean; onCancel: () => void; onSave: (input: RoleContent) => void;
  onAddTemplate: (input: RoleContent) => void;
  onRestore: (position: TeamPosition) => void; onDelete: (position: TeamPosition) => void;
}) {
  const source = position ?? template;
  const [input, setInput] = useState(source ? inputOf(source) : emptyRole);
  return <form className="team-role-form" onSubmit={event => { event.preventDefault(); if (input.name.trim()) onSave(input); }}>
    {template && <p className="muted small">来源模板 · {template.template_name}</p>}
    <RoleFields value={input} disabled={busy} onChange={setInput} />
    {position && <div className="agent-editor-actions">
      {position.template && <button type="button" className="btn ghost icon-button small" disabled={busy} aria-label="从模板恢复" title="从模板恢复"
        onClick={() => onRestore(position)}><Icon name="undo" /></button>}
      <button type="button" className="btn ghost icon-button small danger" disabled={busy} aria-label="删除职位" title="删除职位"
        onClick={() => onDelete(position)}><Icon name="trash" /></button>
    </div>}
    <DialogActions>
      {position && <button type="button" className="btn" disabled={busy || !input.name.trim()}
        onClick={() => onAddTemplate(input)}>添加为职位模板</button>}
      <button type="button" className="btn" disabled={busy} onClick={onCancel}>取消</button>
      <button type="submit" className="btn primary" disabled={busy || !input.name.trim()}>保存职位</button>
    </DialogActions>
  </form>;
}

function MembersForm({ position, agents, error, retry, busy, onCancel, onSave }: {
  position: TeamPosition; agents?: TeamAgent[]; error: string; retry: () => void;
  busy: boolean; onCancel: () => void; onSave: (members: string[]) => void;
}) {
  const [members, setMembers] = useState(new Set(position.members));
  const [query, setQuery] = useState("");
  const term = query.trim().toLocaleLowerCase();
  const options = (agents ?? []).filter(agent => !agent.archived || position.members.includes(agent.id))
    .map(agent => ({ id: agent.id, name: agent.name, archived: agent.archived }));
  if (agents) options.push(...position.members.filter(id => !agents.some(agent => agent.id === id))
    .map(id => ({ id, name: `不可用的智能体 · ${id.slice(0, 8)}`, archived: false })));
  const counts = new Map<string, number>();
  for (const agent of options) counts.set(agent.name, (counts.get(agent.name) ?? 0) + 1);
  const visible = options.filter(agent => agent.name.toLocaleLowerCase().includes(term) || agent.id.includes(term));
  return <>
    <div className="ui-form">
      <div className="member-selection-heading">
        <strong>{position.name}</strong>
        {agents && <span className="small muted" role="status">{members.size ? `已选 ${members.size} 位智能体` : "职位空缺"}</span>}
      </div>
      {error && <ReadFailure message={`读取智能体失败。${error}`} retry={retry} />}
      {!agents && !error && <DetailLoading>正在读取智能体…</DetailLoading>}
      {agents && <>
        <SearchField label="搜索智能体" placeholder="按名称或 ID 搜索智能体" value={query} onChange={setQuery} disabled={busy} />
        {visible.length > 0 ? <DetailList label="可选智能体">
          {visible.map(agent => <label key={agent.id} className="team-role-option member-selection-option">
            <input type="checkbox" disabled={busy} checked={members.has(agent.id)} onChange={event => {
              const next = new Set(members);
              if (event.target.checked) next.add(agent.id);
              else next.delete(agent.id);
              setMembers(next);
            }} />
            <Icon name="spark" /><span>{agent.name}{(counts.get(agent.name) ?? 0) > 1 && ` · ${agent.id.slice(0, 8)}`}{agent.archived && "（已归档）"}</span>
          </label>)}
        </DetailList> : <p className="detail-empty">{term ? "没有匹配的智能体。" : "当前没有可分配的智能体。"}</p>}
      </>}
    </div>
    <DialogActions>
      <button type="button" className="btn" disabled={busy} onClick={onCancel}>取消</button>
      <button type="button" className="btn primary" disabled={busy || !agents} onClick={() => onSave([...members])}>保存任命</button>
    </DialogActions>
  </>;
}

function Confirmation({ label, danger, busy, onCancel, onConfirm }: {
  label: string; danger?: boolean; busy: boolean; onCancel: () => void; onConfirm: () => void;
}) {
  return <DialogActions>
    <button type="button" className="btn" disabled={busy} onClick={onCancel}>取消</button>
    <button type="button" className={danger ? "btn danger" : "btn primary"} disabled={busy} onClick={onConfirm}>{label}</button>
  </DialogActions>;
}
