import { useState } from "react";
import { api } from "../../api";
import type { Route } from "../../app/routes";
import { useRefreshSignal } from "../../components/common";
import { DetailLayout, DetailPanelProvider } from "../../components/DetailLayout";
import { DetailContent, DetailList, DetailListRow, DetailLoading, DetailSection } from "../../components/DetailSection";
import Icon from "../../components/Icon";
import PageHeader from "../../layout/PageHeader";
import { SearchField } from "../../components/BoardToolbar";
import type { TargetTeamPositionKind, Team, TeamAgent, TeamPosition } from "../../types";
import { versionOf } from "./RoleControls";
import { PromptContent } from "./TeamPrompt";
import { TeamForm } from "./TeamForms";
import { ReadFailure, ActionDialog } from "../../components/ActionDialog";
import { rememberTeam, teamResource, useTeamAgents } from "./teamResources";
import { useResourceRead } from "../../hooks/useResourceRead";
import { usePositionDialog, type PositionAction } from "./PositionDialogs";
import TeamPositionItem from "./TeamPositionItem";
import { positionKinds, permissionDescription, positionLabel, teamLabels } from "./positionRules";

export default function TeamDetailView({ teamId, initialTitle, navigate }: {
  teamId: string; initialTitle?: string; navigate: (route: Route) => void;
}) {
  const { value: team, error, retry } = useResourceRead(teamResource, teamId);
  useRefreshSignal(retry);
  const agents = useTeamAgents(Boolean(team));
  const content = <div className="main detail-page">
    <PageHeader title={team?.name ?? initialTitle ?? "团队"} icon={<Icon name="team" />}
      actions={team && <TeamActions team={team} retry={() => { retry(); agents.retry(); }} />} />
    {error && <ReadFailure message={`读取团队失败。${error}`} retry={retry} />}
    {team === undefined && !error && <DetailLoading>正在读取团队…</DetailLoading>}
    {team === null && <p className="detail-empty">此团队已移除。</p>}
    {team && <TeamOverview key={team.id} team={team} agents={agents} navigate={navigate} />}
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

export function TeamOverview({ team, agents, navigate }: {
  team: Team; agents: ReturnType<typeof useTeamAgents>; navigate: (route: Route) => void;
}) {
  const editor = usePositionDialog();
  const agentsById = new Map((agents.value ?? []).map(agent => [agent.id, agent]));
  const assignments = new Map<string, TeamPosition[]>();
  for (const position of team.positions) {
    for (const id of position.members) {
      const roles = assignments.get(id) ?? [];
      roles.push(position);
      assignments.set(id, roles);
    }
  }
  const chief = team.positions.find(position => position.kind === "chief");
  const open = (action: PositionAction) => editor.open(team, action);
  const chiefId = chief?.members[0];
  const labels = teamLabels(team);
  const members = [...team.member_ids].sort((a, b) => Number(b === chiefId) - Number(a === chiefId));
  return <DetailLayout panel={<>
    {team.description.trim() && <DetailSection sectionId="overview" label="简介" title={<><Icon name="info" />简介</>}>
      <DetailContent label="简介内容"><p className="detail-description">{team.description}</p></DetailContent>
    </DetailSection>}
    <DetailSection sectionId="guidelines" label="协作约定" title={<><Icon name="chatLines" />协作约定</>}>
      {team.guidelines.trim() ? <PromptContent label="协作约定内容" text={team.guidelines} />
        : <p className="detail-empty">尚未填写协作约定。</p>}
    </DetailSection>
    <DetailSection sectionId="position-permissions" label="职位权限" title={<><Icon name="shield" />职位权限</>} defaultExpanded={false}>
      <DetailList label="固定职位权限">
        {positionKinds.map(kind => <DetailListRow key={kind} title={labels[kind]} description={permissionDescription(kind, team)} />)}
      </DetailList>
      <p className="small muted">{labels.member}身份与职业专长不授予管理权限。职位不开放数据库或其他{labels.member}的私人档案。</p>
    </DetailSection>
  </>}>
    {chief && <TeamPositionItem team={team} position={chief} agents={agents.value} navigate={navigate} open={open} />}
    <DetailSection sectionId="members" label={labels.member} title={<><Icon name="team" />{labels.member}（{members.length}）</>}
      actions={({ expand }) => <button type="button" className="btn ghost icon-button small" aria-label={`添加团队${labels.member}`} title={`添加团队${labels.member}`}
        onClick={() => { expand(); open({ mode: "add-member" }); }}><Icon name="userPlus" /></button>}>
      {agents.error && <ReadFailure message={`读取智能体失败。${agents.error}`} retry={agents.retry} />}
      {!members.length ? <p className="detail-empty">添加智能体，或直接任命负责人。</p>
        : !agents.value && !agents.error ? <DetailLoading>正在读取{labels.member}…</DetailLoading> : <DetailList label={`团队${labels.member}`}>
          {members.map(id => {
            const agent = agentsById.get(id);
            const name = agent?.name ?? `不可用的智能体 · ${id.slice(0, 8)}`;
            const current = assignments.get(id) ?? [];
            const work = current.map(p => positionLabel(p, team)).join("、");
            return <DetailListRow key={id} icon={<Icon name="spark" />} titleHint={name}
              title={<span className="team-member-name">
                <span className="truncate">{name}</span>
                {work && <span className="badge accent" title={work}><span className="truncate">{work}</span></span>}
              </span>}
              description={agent?.specialty}
              meta={agent?.archived && <span className="badge">已归档</span>}
              actions={<>
                {agent && !agent.archived && <button type="button" className="btn ghost icon-button small"
                  aria-label={`安排 ${name} 的分工`} title="安排分工" onClick={() => open({ mode: "assign", agent })}>
                  <Icon name="transfer" />
                </button>}
                <button type="button" className="btn ghost icon-button small" aria-label={`将 ${name} 移出团队`}
                  disabled={current.length > 0} title={current.length ? "请先解除所有任命" : "移出团队"}
                  onClick={() => open({ mode: "remove-member", id, name })}><Icon name="userMinus" /></button>
              </>}
              onOpen={agent && (() => navigate({
                view: "project", projectId: agent.project_id, initialTitle: agent.name, entry: "agent", fromAgents: true,
              }))} />;
          })}
        </DetailList>}
    </DetailSection>
    <LeadSection kind="project_lead" team={team} agents={agents.value} navigate={navigate} open={open} />
    <LeadSection kind="task_lead" team={team} agents={agents.value} navigate={navigate} open={open} />
    {editor.dialog}
  </DetailLayout>;
}

function LeadSection({ kind, team, agents, navigate, open }: {
  kind: TargetTeamPositionKind; team: Team; agents?: TeamAgent[]; navigate: (route: Route) => void; open: (action: PositionAction) => void;
}) {
  const [query, setQuery] = useState("");
  const term = query.trim().toLocaleLowerCase();
  const projects = kind === "project_lead";
  const title = teamLabels(team)[kind];
  const positions = team.positions.filter(position => position.kind === kind);
  const assigned = positions.filter(position => position.members.length);
  const matchingAgents = term && new Set(agents?.filter(agent => agent.name.toLocaleLowerCase().includes(term)).map(agent => agent.id));
  const visible = !matchingAgents ? positions : positions.filter(position => position.name.toLocaleLowerCase().includes(term)
    || position.members.some(id => matchingAgents.has(id)));
  const targetFor = (position: TeamPosition): Route | undefined => {
    const id = position.target_id;
    if (!id) return;
    return projects ? { view: "project", projectId: id, initialTitle: position.name }
      : { view: "workstream", workstreamId: id, initialTitle: position.name };
  };
  return <DetailSection sectionId={kind} label={title} title={<><Icon name={projects ? "project" : "tasks"} />{title}</>}
    defaultExpanded={false} actions={<span className="small muted">已任命 {assigned.length} / {positions.length}</span>}>
    {(positions.length > 8 || query) && <SearchField label={`搜索${title}`} placeholder={projects ? "项目或负责人名称" : "任务或负责人名称"}
      value={query} onChange={setQuery} />}
    {visible.length ? <DetailList label={`${title}列表`} compact>
      {visible.map(position => <TeamPositionItem key={position.id} team={team} position={position} agents={agents}
        target={targetFor(position)} navigate={navigate} open={open} />)}
    </DetailList> : <p className="detail-empty">{term ? "没有匹配的结果。" : projects ? "暂无普通项目。" : "暂无任务。"}</p>}
  </DetailSection>;
}
