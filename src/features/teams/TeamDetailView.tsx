import { useState } from "react";
import { api } from "../../api";
import type { Route } from "../../app/routes";
import { useRefreshSignal } from "../../components/common";
import { DetailLayout, DetailPanelProvider } from "../../components/DetailLayout";
import { DetailContent, DetailList, DetailListRow, DetailLoading, DetailSection } from "../../components/DetailSection";
import Icon from "../../components/Icon";
import PageHeader from "../../layout/PageHeader";
import type { CustomTeamPositionKind, Team, TeamPosition, TeamPositionKind } from "../../types";
import { versionOf } from "./RoleControls";
import { PromptContent } from "./TeamPrompt";
import { TeamForm } from "./TeamForms";
import { ReadFailure, ActionDialog } from "../../components/ActionDialog";
import { rememberTeam, teamAgentsResource, teamResource } from "./teamResources";
import { useResourceRead } from "../../hooks/useResourceRead";
import { usePositionDialog } from "./PositionDialogs";
import TeamPositionItem from "./TeamPositionItem";
import { positionPermissions } from "./positionRules";

export default function TeamDetailView({ teamId, initialTitle, navigate }: {
  teamId: string; initialTitle?: string; navigate: (route: Route) => void;
}) {
  const { value: team, error, retry } = useResourceRead(teamResource, teamId);
  useRefreshSignal(retry);
  const content = <div className="main detail-page">
    <PageHeader title={team?.name ?? initialTitle ?? "团队"} icon={<Icon name="team" />}
      actions={team && <TeamActions team={team} retry={retry} />} />
    {error && <ReadFailure message={`读取团队失败。${error}`} retry={retry} />}
    {team === undefined && !error && <DetailLoading>正在读取团队…</DetailLoading>}
    {team === null && <p className="detail-empty">此团队已移除。</p>}
    {team && <TeamOverview key={team.id} team={team} navigate={navigate} />}
  </div>;
  return <DetailPanelProvider kind="team" enabled={Boolean(team)}>{content}</DetailPanelProvider>;
}

export function TeamActions({ team, retry }: { team: Team; retry: () => void }) {
  const [version, setVersion] = useState<ReturnType<typeof versionOf> | null>(null);
  const close = () => setVersion(null);
  return <>
    <button type="button" className="btn ghost icon-button" aria-label="刷新团队" title="刷新团队" onClick={retry}><Icon name="refresh" /></button>
    <button type="button" className="btn ghost icon-button" aria-label="编辑团队" title="编辑团队"
      onClick={() => setVersion(versionOf(team))}><Icon name="edit" /></button>
    {version && <ActionDialog title="编辑团队" onClose={close}>
      {({ busy, onCancel, run }) => <TeamForm team={team} busy={busy} onCancel={onCancel}
        onSave={input => run(async () => rememberTeam(await api.changeTeam(version, { action: "update", input })))} />}
    </ActionDialog>}
  </>;
}

export function TeamOverview({ team, navigate }: { team: Team; navigate: (route: Route) => void }) {
  const editor = usePositionDialog();
  const agents = useResourceRead(teamAgentsResource, "agents");
  const agentsById = new Map((agents.value ?? []).map(agent => [agent.id, agent]));
  const memberRoles = new Map<string, Set<string>>();
  for (const position of team.positions) {
    for (const id of position.members) {
      const roles = memberRoles.get(id) ?? new Set<string>();
      roles.add(position.name);
      memberRoles.set(id, roles);
    }
  }
  const chief = team.positions.find(position => position.kind === "chief");
  const sections: { kind: TeamPositionKind; title: string; empty: string; custom?: CustomTeamPositionKind }[] = [
    { kind: "office", title: "总务处", empty: "暂无总务处职位。", custom: "office" },
    { kind: "specialist", title: "专项组", empty: "暂无专项组职位。", custom: "specialist" },
    { kind: "project_lead", title: "项目负责人", empty: "暂无项目负责人席位。" },
    { kind: "task_lead", title: "任务负责人", empty: "暂无任务负责人席位。" },
  ];
  function targetFor(position: TeamPosition): Route | undefined {
    const id = position.target_id;
    if (!id) return;
    if (position.kind === "project_lead") {
      return { view: "project", projectId: id, initialTitle: position.name };
    }
    if (position.kind === "task_lead") {
      return { view: "workstream", workstreamId: id, initialTitle: position.name };
    }
  }
  return <DetailLayout panel={<>
    <DetailSection sectionId="overview" label="团队目标" title={<><Icon name="info" />团队目标</>}>
      {team.description ? <DetailContent label="团队目标内容"><p className="detail-description">{team.description}</p></DetailContent>
        : <p className="detail-empty">尚未填写团队目标。</p>}
    </DetailSection>
    <DetailSection sectionId="guidelines" label="协作约定" title={<><Icon name="chatLines" />协作约定</>}>
      {team.guidelines.trim() ? <PromptContent label="协作约定内容" text={team.guidelines} />
        : <p className="detail-empty">尚未填写协作约定。</p>}
    </DetailSection>
    <DetailSection sectionId="members" label="成员" title={<><Icon name="team" />成员（{memberRoles.size}）</>}>
      {agents.error && <ReadFailure message={`读取智能体失败。${agents.error}`} retry={agents.retry} />}
      {memberRoles.size > 0 ? <DetailList label="团队成员">
        {[...memberRoles].map(([id, positions]) => {
          const agent = agentsById.get(id);
          const name = agent?.name ?? (agents.value ? `不可用的智能体 · ${id.slice(0, 8)}` : id.slice(0, 8));
          return <DetailListRow key={id} icon={<Icon name="spark" />} title={name} description={[...positions].join("、")}
            meta={agent?.archived && <span className="badge warn">已归档</span>}
            actions={agent && !agent.archived && <button type="button" className="btn ghost icon-button small" aria-label={`调任 ${agent.name}`}
              title="调任智能体" onClick={() => editor.open(team, { mode: "transfer", agent })}><Icon name="transfer" /></button>}
            onOpen={agent && (() => navigate({
              view: "project", projectId: agent.project_id, initialTitle: agent.name, entry: "agent", fromAgents: true,
            }))} />;
        })}
      </DetailList> : <p className="detail-empty">暂无团队成员。</p>}
    </DetailSection>
    <DetailSection sectionId="position-permissions" label="职位权限" title={<><Icon name="shield" />职位权限</>} defaultExpanded={false}>
      <DetailList label="固定职位权限">
        {Object.values(positionPermissions).map(({ label, description }) => <DetailListRow key={label} title={label} description={description} />)}
      </DetailList>
      <p className="small muted">智能体按当前职位获得权限。调度会话与向运行中的终端发送输入分别校验。</p>
    </DetailSection>
  </>}>
    {chief && <TeamPositionItem team={team} position={chief} agents={agents.value}
      navigate={navigate} open={action => editor.open(team, action)} />}
    {sections.map(({ kind, title, empty, custom }) => {
      const positions = team.positions.filter(position => position.kind === kind);
      const positionLabel = `${title}职位`;
      return <DetailSection key={kind} sectionId={kind} label={title} title={<><Icon name="file" />{title}</>}
        actions={custom && <>
          <button type="button" className="btn ghost icon-button small" aria-label={`从模板添加${positionLabel}`}
            title={`从模板添加${positionLabel}`} onClick={() => editor.open(team, { mode: "pick-template", kind: custom })}><Icon name="adopt" /></button>
          <button type="button" className="btn ghost icon-button small" aria-label={`新建${positionLabel}`}
            title={`新建${positionLabel}`} onClick={() => editor.open(team, { mode: "create", kind: custom })}><Icon name="plus" /></button>
        </>}>
        {positions.length ? <DetailList label={`${title}列表`} compact>
          {positions.map(position => <TeamPositionItem key={position.id} team={team} position={position} agents={agents.value} target={targetFor(position)}
            navigate={navigate} open={action => editor.open(team, action)} />)}
        </DetailList> : <p className="detail-empty">{empty}</p>}
      </DetailSection>;
    })}
    {editor.dialog}
  </DetailLayout>;
}
