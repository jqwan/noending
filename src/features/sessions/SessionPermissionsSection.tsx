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
  if (!p.plugin_enabled) return <div className="detail-empty">NoEnding 插件已停用</div>;

  const project = p.history_scope === "project" && p.project_id;
  const history = { ordinary_projects: "全部普通项目与本人档案", profile: "本人档案", project: "本项目", self: "仅本会话" };
  const tasks = { workspace: "共享任务和本人智能体项目任务", project: "本项目关联任务", self: null, none: null };
  const automatic = [p.supports_mail_wake && "来信唤醒", p.supports_auto_resume && "续接",
    p.supports_auto_start && "新建会话"].filter(Boolean).join("、");

  return <DetailFields>
    {p.agent_id && <Field label="智能体" copyValue={p.agent_id} copyTitle="复制智能体 ID">
      <div className="truncate" title={p.project_name ?? undefined}>{p.project_name || p.agent_id}</div>
    </Field>}
    <Field label="历史消息">{project
      ? <button className="link truncate" title={p.project_name || "本项目"} onClick={() => navigate({ view: "project", projectId: project })}>{p.project_name || "本项目"}</button>
      : history[p.history_scope]}</Field>
    {tasks[p.task_scope] && <Field label="任务查阅">{tasks[p.task_scope]}</Field>}
    {p.supports_instruction && <Field label="接单方式">{p.supports_auto_assign ? (p.agent_id ? "指定或本智能体内自动分配" : "指定或项目自动分配") : "仅接受指定"}</Field>}
    {automatic && <Field label="自动操作">{automatic}</Field>}
  </DetailFields>;
}
