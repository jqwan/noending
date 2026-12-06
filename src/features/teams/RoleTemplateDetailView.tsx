import { useEffect, useState } from "react";
import { api } from "../../api";
import { invalidateTargets } from "../../app/removedTargets";
import type { Route } from "../../app/routes";
import { Field } from "../../components/common";
import { DetailLayout, DetailPanelProvider } from "../../components/DetailLayout";
import { DetailContent, DetailFields, DetailList, DetailListRow, DetailLoading, DetailSection } from "../../components/DetailSection";
import DialogActions from "../../components/DialogActions";
import Icon from "../../components/Icon";
import PageHeader from "../../layout/PageHeader";
import type { RoleApplicationVersion, RoleTemplate, RoleTemplateApplications, TeamRoleApplicationVersion } from "../../types";
import { ContentPreview, FileWarnings, versionOf } from "../agents/AgentRoles";
import { TemplateForm } from "./TeamForms";
import { ReadFailure, ActionDialog } from "../../components/ActionDialog";
import { PromptContent } from "./TeamPrompt";
import { forgetRoleTemplate, rememberRoleTemplate, roleTemplateResource, teamResource } from "./teamResources";
import { useResourceRead } from "../../hooks/useResourceRead";

type Dialog =
  | { mode: "edit"; template: RoleTemplate }
  | { mode: "delete"; template: RoleTemplate }
  | { mode: "apply"; template: RoleTemplate; applications: RoleTemplateApplications };

export default function RoleTemplateDetailView({ templateId, initialTitle, navigate }: {
  templateId: string; initialTitle?: string; navigate: (route: Route) => void;
}) {
  const { value: template, error, retry } = useResourceRead(roleTemplateResource, templateId);
  const [dialog, setDialog] = useState<Dialog | null>(null);
  const [failures, setFailures] = useState<string[]>([]);
  const [refresh, setRefresh] = useState(0);
  const applications = useApplications(template, refresh);
  const board = { view: "team-roles", tab: "templates" } as const;

  return <DetailPanelProvider kind="role-template"><div className="main detail-page">
    <PageHeader title={template?.template_name ?? initialTitle ?? "职位模板"} icon={<Icon name="file" />} actions={template && <>
      <button type="button" className="btn ghost icon-button" aria-label="刷新模板" title="刷新模板" onClick={() => {
        retry();
        setRefresh(count => count + 1);
      }}><Icon name="refresh" /></button>
      <button type="button" className="btn ghost icon-button" aria-label="编辑模板" title="编辑模板"
        onClick={() => setDialog({ mode: "edit", template })}><Icon name="edit" /></button>
      <button type="button" className="btn ghost icon-button" aria-label="批量应用模板" title="批量应用模板" disabled={!applications.value}
        onClick={() => { if (applications.value) setDialog({ mode: "apply", template, applications: applications.value }); }}><Icon name="adopt" /></button>
      <button type="button" className="btn ghost icon-button danger" aria-label="删除模板" title="删除模板"
        onClick={() => setDialog({ mode: "delete", template })}><Icon name="trash" /></button>
    </>} />
    {error && <ReadFailure message={`读取职位模板失败。${error}`} retry={retry} />}
    <FileWarnings failures={failures} message="以下文件的职位变更未能保存。" />
    {template === undefined && !error && <DetailLoading>正在读取职位模板…</DetailLoading>}
    {template === null && <p className="detail-empty">此职位模板已移除。</p>}
    {template && <DetailLayout panel={<>
      <DetailSection sectionId="properties" label="属性" title={<><Icon name="info" />属性</>}>
        <DetailFields>
          <Field label="默认职位名称"><span>{template.name}</span></Field>
          <Field label="模板 ID" copyValue={template.id} copyTitle="复制模板 ID"><span className="mono">{template.id}</span></Field>
        </DetailFields>
      </DetailSection>
      <DetailSection sectionId="applications" label="关联职位" title={<><Icon name="list" />关联职位</>}>
        {applications.error && <ReadFailure message={`读取关联职位失败。${applications.error}`}
          retry={() => setRefresh(count => count + 1)} />}
        <ApplicationWarnings value={applications.value} />
        {!applications.value && !applications.error && <DetailLoading>正在读取关联职位…</DetailLoading>}
        {applications.value && <ApplicationList value={applications.value} navigate={navigate} />}
      </DetailSection>
    </>}>
      <DetailSection sectionId="overview" label="模板简介" title={<><Icon name="info" />简介</>}>
        {template.description ? <DetailContent label="模板简介内容"><p className="detail-description">{template.description}</p></DetailContent>
          : <p className="detail-empty">尚未填写简介。</p>}
      </DetailSection>
      <DetailSection sectionId="prompt" label="职位提示词" title={<><Icon name="file" />职位提示词</>}>
        {template.prompt.trim() ? <PromptContent label="模板提示词内容" text={template.prompt} />
          : <p className="detail-empty">尚未填写职位提示词。</p>}
      </DetailSection>
    </DetailLayout>}
    {dialog && <ActionDialog wide={dialog.mode !== "delete"} title={{ edit: "编辑职位模板", delete: "删除职位模板？", apply: "批量应用模板" }[dialog.mode]}
      onClose={() => setDialog(null)}>
      {({ busy, onCancel, run }) => {
        const source = dialog.template;
        if (dialog.mode === "edit") return <TemplateForm template={source} busy={busy} onCancel={onCancel}
          onSave={input => void run(async () => {
            rememberRoleTemplate(await api.saveRoleTemplate(input, versionOf(source)));
            teamResource.clear();
          })} />;
        if (dialog.mode === "delete") return <>
          <p>删除「{source.template_name}」后，已创建的团队职位和智能体职位会保留原有内容。</p>
          <DialogActions>
            <button type="button" className="btn" disabled={busy} onClick={onCancel}>取消</button>
            <button type="button" className="btn danger" disabled={busy} onClick={() => void run(async () => {
              await api.deleteRoleTemplate(versionOf(source));
              forgetRoleTemplate(source.id);
              teamResource.clear();
              invalidateTargets({ roleTemplateIds: [source.id], replacement: board });
            })}>确认删除模板</button>
          </DialogActions>
        </>;
        return <ApplyTemplate template={source} value={dialog.applications} busy={busy} onCancel={onCancel}
          onSave={(agents, teams) => void run(async () => {
            const result = await api.applyRoleTemplate(versionOf(source), agents, teams);
            setFailures(result.write_failures);
            for (const id of new Set(teams.map(row => row.team_id))) teamResource.clear(id);
            setRefresh(count => count + 1);
          })} />;
      }}
    </ActionDialog>}
  </div></DetailPanelProvider>;
}

function useApplications(template: RoleTemplate | null | undefined, refresh: number) {
  const [snapshot, setSnapshot] = useState<{ revision: string; value: RoleTemplateApplications }>();
  const [error, setError] = useState("");
  const id = template?.id;
  const revision = template?.revision;
  useEffect(() => {
    if (id === undefined || revision === undefined) return;
    let active = true;
    setError("");
    api.roleTemplateApplications({ id, revision }).then(value => {
      if (active) setSnapshot({ revision, value });
    }).catch(failure => { if (active) setError(String(failure)); });
    return () => { active = false; };
  }, [id, revision, refresh]);
  return { value: snapshot?.revision === revision ? snapshot?.value : undefined, error };
}

function ApplicationWarnings({ value }: { value?: RoleTemplateApplications }) {
  return <>
    <FileWarnings failures={value?.unreadable_teams ?? []} message="部分团队无法读取。" />
    <FileWarnings failures={value?.unreadable_archives ?? []} message="部分智能体档案无法读取。" />
  </>;
}

function ApplicationList({ value, navigate }: { value: RoleTemplateApplications; navigate: (route: Route) => void }) {
  if (!value.team_applications.length && !value.applications.length) return <p className="detail-empty">尚未应用到任何职位。</p>;
  return <DetailList label="模板关联职位">
    {value.team_applications.map(({ team_id, team_name, role }) => <DetailListRow key={`team:${team_id}:${role.id}`}
      icon={<Icon name="team" />} title={role.name} description={team_name} meta={role.customized ? "已自定义" : undefined}
      onOpen={() => navigate({ view: "team", teamId: team_id, initialTitle: team_name })} />)}
    {value.applications.map(({ project_id, agent_name, role }) => <DetailListRow key={`agent:${project_id}:${role.id}`}
      icon={<Icon name="spark" />} title={role.name} description={agent_name} meta={role.customized ? "已自定义" : undefined}
      onOpen={() => navigate({ view: "project", projectId: project_id, initialTitle: agent_name, entry: "agent", fromAgents: true })} />)}
  </DetailList>;
}

function ApplyTemplate({ template, value, busy, onCancel, onSave }: {
  template: RoleTemplate; value: RoleTemplateApplications; busy: boolean; onCancel: () => void;
  onSave: (roles: RoleApplicationVersion[], teamRoles: TeamRoleApplicationVersion[]) => void;
}) {
  const items = [
    ...value.team_applications.map(({ team_id, team_name, role }) => ({
      key: `team:${team_id}:${role.id}`, label: team_name, role, target: { team_id, ...versionOf(role) },
    })),
    ...value.applications.map(({ project_id, agent_name, role }) => ({
      key: `agent:${project_id}:${role.id}`, label: agent_name, role, target: { project_id, ...versionOf(role) },
    })),
  ].filter(({ role }) => role.description !== template.description || role.prompt !== template.prompt);
  const [selected, setSelected] = useState(() => new Set(items.filter(item => !item.role.customized).map(item => item.key)));
  const save = () => {
    const roles: RoleApplicationVersion[] = [];
    const teamRoles: TeamRoleApplicationVersion[] = [];
    for (const { key, target } of items) {
      if (!selected.has(key)) continue;
      if ("team_id" in target) teamRoles.push(target);
      else roles.push(target);
    }
    onSave(roles, teamRoles);
  };

  return <>
    <ApplicationWarnings value={value} />
    {items.length ? <>
      <p>将「{template.template_name}」的简介和提示词应用到选中的职位。各职位名称和任命会保留。</p>
      <DetailList label="待更新职位">
        {items.map(({ key, label, role }) => <div className="agent-role-application" key={key}>
          <label className="agent-role-option">
            <input type="checkbox" checked={selected.has(key)} disabled={busy} onChange={event => {
              const next = new Set(selected);
              if (event.target.checked) next.add(key);
              else next.delete(key);
              setSelected(next);
            }} />
            <span>{label} · {role.name}</span>
          </label>
          {role.customized && <p className="muted small">含自定义内容，选中后将覆盖。</p>}
          <details><summary>查看变更</summary><ContentPreview current={role} next={template} /></details>
        </div>)}
      </DetailList>
    </> : <p className="detail-empty">没有需要更新的关联职位。</p>}
    <DialogActions>
      <button type="button" className="btn" disabled={busy} onClick={onCancel}>取消</button>
      <button type="button" className="btn primary" disabled={busy || !selected.size} onClick={save}>
        应用到 {selected.size} 个职位
      </button>
    </DialogActions>
  </>;
}
