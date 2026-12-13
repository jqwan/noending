import type { Route } from "../../app/routes";
import { ReadFailure } from "../../components/ActionDialog";
import { DetailList, DetailLoading, DetailSection } from "../../components/DetailSection";
import Icon from "../../components/Icon";
import { useResourceRead } from "../../hooks/useResourceRead";
import type { TargetTeamPositionKind } from "../../types";
import { teamLabels } from "./positionRules";
import { usePositionDialog } from "./PositionDialogs";
import TeamPositionItem from "./TeamPositionItem";
import { teamAgentsResource, useWorkspaceTeam } from "./teamResources";

export default function TargetAppointmentSection({ kind, targetId, navigate }: {
  kind: TargetTeamPositionKind;
  targetId: string;
  navigate: (route: Route) => void;
}) {
  const { team, value, error, retry } = useWorkspaceTeam();
  const editor = usePositionDialog();
  const position = team?.positions.find(candidate => candidate.kind === kind && candidate.target_id === targetId);
  const agents = useResourceRead(teamAgentsResource, "agents", Boolean(position?.members.length));
  const title = teamLabels(team)[kind];
  return <>
    <DetailSection sectionId={kind} label={title} title={<><Icon name="team" />{title}</>}>
      {error && <ReadFailure message={`读取团队失败。${error}`} retry={retry} />}
      {!value && !error && <DetailLoading>正在读取负责人…</DetailLoading>}
      {agents.error && <ReadFailure message={`读取智能体失败。${agents.error}`} retry={agents.retry} />}
      {team && position && <DetailList label={`${title}席位`} compact>
        <TeamPositionItem team={team} position={position} agents={agents.value} navigate={navigate}
          open={action => editor.open(team, action)} />
      </DetailList>}
      {value && !position && <p className="detail-empty">负责人席位不可用。</p>}
    </DetailSection>
    {editor.dialog}
  </>;
}
