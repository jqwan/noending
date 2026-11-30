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
  const roles = profile.roles.join("、");
  const assignments = teams.map(team => team.label).join("；");
  return <>
    {profile.intro && <span className="ws-card-desc" title={profile.intro}>{profile.intro}</span>}
    {roles && <span className="agent-board-line" title={`个人职位：${roles}`}>
      <Icon name="file" /><span className="sr-only">个人职位：</span><span className="truncate">{roles}</span>
    </span>}
    {assignments && <span className="agent-board-line" title={`团队任职：${assignments}`}>
      <Icon name="team" /><span className="sr-only">团队任职：</span><span className="truncate">{assignments}</span>
    </span>}
    {profile.warning && <span className="agent-board-line"><span className="badge warn">{profile.warning}</span></span>}
  </>;
}
