import { useState } from "react";
import type { Route } from "../../app/routes";
import { ReadFailure } from "../../components/ActionDialog";
import { useDetailPanel } from "../../components/DetailLayout";
import { DetailFields, DetailLoading, DetailSection, useDetailSectionControls } from "../../components/DetailSection";
import Icon from "../../components/Icon";
import { Field, useRefreshSignal } from "../../components/common";
import { useResourceRead } from "../../hooks/useResourceRead";
import type { SessionDetail, SessionPermissions } from "../../types";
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
  const agent = p.history_scope === "ordinary_projects";
  const project = p.history_scope === "project" && !!p.project_id;
  const scope = agent ? "全部普通项目与本人档案" : project ? "本项目" : "仅本会话";
  return <DetailFields>
    <Field label="身份" copyValue={p.agent_id} copyTitle="复制智能体 ID">{p.agent_id ? p.project_name || p.agent_id : project ? "普通项目会话" : "独立会话"}</Field>
    <Field label="原文与摘要">{project && p.project_id ? <button className="link" onClick={() => navigate({view:"project",projectId:p.project_id!})}>{p.project_name || scope}</button> : scope}</Field>
    <Field label="内嵌终端文件">{agent ? "普通文件和本人档案" : "普通文件，受系统与工具权限约束"}</Field>
    <Field label="任务查阅">{p.task_scope === "workspace" ? "全部共享任务" : p.task_scope === "project" ? "本项目关联任务" : "无"}</Field>
    <Field label="共享文档">{p.can_edit_documents ? "可维护能查阅的未归档任务文档" : "无"}</Field>
    <Field label="任务管理">{agent || project ? <>{agent ? "本人负责的任务，其他分身须先接续" : "可创建任务，仅管理本会话负责的任务"}{p.managed_task_ids.map(id => <button key={id} className="link" onClick={() => navigate({view:"workstream",workstreamId:id})}>{id}</button>)}</> : "无"}</Field>
    <Field label="会话调度">{!p.can_dispatch ? "不可调度" : agent ? "关联普通项目会话和本人分身" : "所负责任务关联的普通项目会话"}</Field>
    <Field label="信箱">仅本会话</Field>
  </DetailFields>;
}
