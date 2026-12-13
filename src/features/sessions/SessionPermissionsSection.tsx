import { api } from "../../api";
import type { Route } from "../../app/routes";
import { ReadFailure } from "../../components/ActionDialog";
import { useDetailPanel } from "../../components/DetailLayout";
import { DetailFields, DetailList, DetailListRow, DetailLoading, DetailSection, useDetailSectionControls } from "../../components/DetailSection";
import Icon from "../../components/Icon";
import { Field, useRefreshSignal } from "../../components/common";
import { createReadResource } from "../../hooks/readResource";
import { useResourceRead } from "../../hooks/useResourceRead";
import type { SessionDetail, SessionPermissions } from "../../types";
import { positionLabel, permissionDescription } from "../teams/positionRules";

const permissionsResource = createReadResource((id: string) => api.getSessionPermissions(id));

export default function SessionPermissionsSection({ detail, navigate }: { detail: SessionDetail; navigate: (route: Route) => void }) {
  return <DetailSection sectionId="session-permissions" label="会话权限" title={<><Icon name="shield" />会话权限</>} defaultExpanded={false}>
    <PermissionDetails detail={detail} navigate={navigate} />
  </DetailSection>;
}

function PermissionDetails({ detail, navigate }: { detail: SessionDetail; navigate: (route: Route) => void }) {
  const section = useDetailSectionControls();
  const panel = useDetailPanel();
  const visible = Boolean(section?.expanded && (panel?.open ?? true));
  const { value, error, retry } = useResourceRead(permissionsResource, detail.session.id, visible);
  useRefreshSignal(() => { if (visible) retry(); });
  if (!visible) return null;
  return <>
    {error && <ReadFailure message={`读取会话权限失败。${error}`} retry={retry} />}
    {!value && !error && <DetailLoading>正在读取会话权限…</DetailLoading>}
    {value && <>
      <DetailFields>
        <Field label="会话智能体" copyValue={value.agent_id ?? undefined}>
          {value.agent_id ? <code>{value.agent_id}</code> : "未绑定智能体"}
        </Field>
        <Field label="任务执行">已核验的有效会话可凭任务 ID 查看未归档任务的说明和事项，追加署名进展。</Field>
        <Field label="历史原文范围">{historyScope(value, detail, navigate)}</Field>
        <Field label="全工作区摘要">{value.summary_workspace ? "可查阅普通项目摘要" : "无全工作区摘要权限"}</Field>
      </DetailFields>
      {value.positions.length > 0 ? <DetailList label="职位权限来源">
        {value.positions.map(position => {
          const route = positionRoute(position);
          return <DetailListRow key={position.id} icon={<Icon name="file" />} title={positionLabel(position, value)}
            description={permissionDescription(position.kind, value)} onOpen={() => navigate(route)} />;
        })}
      </DetailList> : <p className="detail-empty">当前会话没有职位权限来源。</p>}
      <button type="button" className="btn small ghost" onClick={retry}>刷新会话权限</button>
    </>}
  </>;
}

function historyScope(permissions: SessionPermissions, detail: SessionDetail, navigate: (route: Route) => void) {
  switch (permissions.history_scope) {
    case "assigned": return "已任职的项目和任务协作会话，以及本会话的基础范围";
    case "self": return "当前会话";
    case "project": {
      const id = permissions.project_id;
      if (!id) return "当前项目";
      const path = detail.workspace_path;
      const name = path?.project_id === id ? path.project_name : undefined;
      return <button type="button" className="link" onClick={() => navigate({ view: "project", projectId: id, initialTitle: name })}>
        {name || "当前项目"}
      </button>;
    }
  }
}

function positionRoute(position: SessionPermissions["positions"][number]): Route {
  if (position.kind === "project_lead" && position.target_id) {
    return { view: "project", projectId: position.target_id, initialTitle: position.name };
  }
  if (position.kind === "task_lead" && position.target_id) {
    return { view: "workstream", workstreamId: position.target_id, initialTitle: position.name };
  }
  return { view: "team-roles" };
}
