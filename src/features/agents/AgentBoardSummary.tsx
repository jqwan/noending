import "./agents.css";
import Icon from "../../components/Icon";
import type { AgentBoardProfile } from "../../types";

export interface AgentBoardDetails {
  profile: AgentBoardProfile;
  teams: { id: string; label: string }[];
}

export default function AgentBoardSummary({ details }: { details?: AgentBoardDetails }) {
  if (!details) return null;
  const { profile, teams } = details;
  const assignments = teams.map(team => team.label).join("；");
  return <>
    {profile.specialty && <span className="agent-board-line" title={`职业专长：${profile.specialty}`}>
      <Icon name="spark" /><span className="sr-only">职业专长：</span><span className="truncate">{profile.specialty}</span>
    </span>}
    {profile.intro && <span className="ws-card-desc" title={profile.intro}>{profile.intro}</span>}
    {assignments && <span className="agent-board-line" title={`团队与分工：${assignments}`}>
      <Icon name="team" /><span className="sr-only">团队与分工：</span><span className="truncate">{assignments}</span>
    </span>}
    {profile.warning && <span className="agent-board-line"><span className="badge warn">{profile.warning}</span></span>}
  </>;
}
