import "./agents.css";
import Icon from "../../components/Icon";
import type { AgentBoardProfile } from "../../types";

export interface AgentBoardDetails {
  profile: AgentBoardProfile;
}

export default function AgentBoardSummary({ details }: { details?: AgentBoardDetails }) {
  if (!details) return null;
  const { profile } = details;
  return <>
    {profile.specialty && <span className="agent-board-line" title={`职业专长：${profile.specialty}`}>
      <Icon name="spark" /><span className="sr-only">职业专长：</span><span className="truncate">{profile.specialty}</span>
    </span>}
    {profile.warning && <span className="agent-board-line"><span className="badge warn">{profile.warning}</span></span>}
  </>;
}
