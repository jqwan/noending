import { Fragment, useState, type ReactNode } from "react";
import type { Route } from "../../app/routes";
import { ReadFailure } from "../../components/ActionDialog";
import { useDetailPanel } from "../../components/DetailLayout";
import { DetailFields, DetailLoading, DetailSection, useDetailSectionControls } from "../../components/DetailSection";
import Icon from "../../components/Icon";
import { Field, useRefreshSignal } from "../../components/common";
import { useResourceRead } from "../../hooks/useResourceRead";
import type { SessionDetail, SessionPermissions } from "../../types";
import { teamLabels } from "../teams/positionRules";
import { sessionPermissionsResource } from "./sessionDetailCache";
import "./sessions.css";

type Navigate = (route: Route) => void;

export default function SessionPermissionsSection({ detail, navigate }: { detail: SessionDetail; navigate: Navigate }) {
  const [refresh, setRefresh] = useState(0);
  return <DetailSection sectionId="session-permissions" className="session-permissions" label="会话权限"
    title={<><Icon name="shield" />会话权限</>} defaultExpanded={false}
    actions={({ expanded }) => expanded && <button type="button" className="btn ghost icon-button small"
      title="刷新会话权限" aria-label="刷新会话权限" onClick={() => setRefresh(n => n + 1)}><Icon name="refresh" /></button>}>
    <PermissionDetails key={refresh} id={detail.session.id} navigate={navigate} />
  </DetailSection>;
}

function PermissionDetails({ id, navigate }: { id: string; navigate: Navigate }) {
  const section = useDetailSectionControls();
  const panel = useDetailPanel();
  const visible = Boolean(section?.expanded && (panel?.open ?? true) && !panel?.files?.showing);
  const { value, error, retry } = useResourceRead(sessionPermissionsResource, id, visible);
  useRefreshSignal(() => { if (visible) retry(); });
  if (!visible) return null;
  if (error) return <ReadFailure message={`读取会话权限失败。${error}`} retry={retry} />;
  if (!value) return <DetailLoading>正在读取会话权限…</DetailLoading>;
  return <PermissionFields permissions={value} navigate={navigate} />;
}

function PermissionFields({ permissions: p, navigate }: { permissions: SessionPermissions; navigate: Navigate }) {
  const labels = teamLabels(p);
  const chief = p.positions.some(role => role.kind === "chief");
  const targets = (kind: "project_lead" | "task_lead") => p.positions.flatMap(role =>
    role.kind === kind && role.target_id ? [{ id: role.target_id, name: role.name }] : []);
  const projects = targets("project_lead");
  const tasks = targets("task_lead");
  const roles = [...new Set(p.positions.map(role => labels[role.kind]))];
  const projectLink = (id: string, name: string) => <button type="button" className="link"
    onClick={() => navigate({ view: "project", projectId: id, initialTitle: name })}>{name}</button>;
  const projectScope = chief ? "全部普通项目" : join(projects.map(role => projectLink(role.id, role.name)));
  const taskScope = tasks.map(role => <button type="button" className="link"
    onClick={() => navigate({ view: "workstream", workstreamId: role.id, initialTitle: role.name })}>{role.name}</button>);
  const projectName = projects.length === 1 ? `「${projects[0].name}」` : "负责的项目";
  const covered = projects.length === 1 ? `仅关联${projectName}的任务`
    : projects.length > 1 ? "全部关联项目均由本人负责的任务" : null;
  const related = p.history_scope === "project" ? "所属项目的关联任务"
    : projects.length > 0 && `${projectName}的关联任务`;
  const appointmentScope = projects.length === 1 ? `任务仅关联${projectName}` : "任务的全部关联项目均由本人负责";
  const allTasks = "普通项目关联任务及独立任务";
  const history = {
    ordinary_projects: "本人档案和全部普通项目",
    profile: "本人档案",
    project: p.project_id && projectLink(p.project_id, p.project_name || "所属项目"),
    self: "仅本会话",
  }[p.history_scope];

  return <DetailFields>
    <Field label="身份" copyValue={p.agent_id} copyTitle="复制智能体 ID">
      {p.agent_id ? p.project_name || p.agent_id : p.history_scope === "project" ? "普通项目会话" : "独立会话"}
      {roles.length > 0 && <> · <button className="link" type="button"
        onClick={() => navigate({ view: "team-roles" })}>{roles.join("、")}</button></>}
    </Field>
    <Field label="原文与摘要">{history}</Field>
    <Field label="任务摘要">{chief ? allTasks : join([related, ...taskScope, "本会话的协作任务"])}</Field>
    <Field label="摘要更新">{join([
      p.agent_id ? "本人档案" : "本会话", projects.length > 0 && "负责的项目及其会话",
      chief ? "可查阅的任务" : tasks.length > 0 && "负责的任务",
    ])}</Field>
    {p.history_scope === "ordinary_projects" && <Field label="名片编辑">本人的专长、简介和联系会话</Field>}
    {p.task_execution && <Field label="任务执行">凭 ID 查未归档任务及事项，追加署名进展</Field>}
    {(chief || projects.length > 0) && <>
      <Field label="项目管理">{projectScope}</Field>
      <Field label="会话调度">{chief ? `新建或续接普通项目会话，为其他${labels.member}新建会话` : "在负责的项目中新建或续接会话"}</Field>
    </>}
    {(chief || covered || tasks.length > 0) && <Field label="任务管理">
      {chief ? allTasks : join([...taskScope, covered])}
    </Field>}
    {chief && <Field label="团队管理">编辑团队和职位，创建智能体，管理{labels.member}</Field>}
    {(chief || covered) && <Field label="职位任免">
      {chief ? `${labels.project_lead}、${labels.task_lead}` : `${labels.task_lead}（${appointmentScope}）`}，须{labels.user}授权
    </Field>}
  </DetailFields>;
}

function join(values: ReactNode[]) {
  return values.filter(Boolean).map((value, index) => <Fragment key={index}>{index > 0 && "、"}{value}</Fragment>);
}
