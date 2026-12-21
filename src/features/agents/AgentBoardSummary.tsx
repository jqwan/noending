import "./agents.css";
import type { AgentBoardProfile } from "../../types";

export interface AgentBoardDetails {
  profile: AgentBoardProfile;
}

export default function AgentBoardSummary({ details }: { details?: AgentBoardDetails }) {
  if (!details) return null;
  const { profile } = details;
  return <>
    {profile.warning && <span className="agent-board-line"><span className="badge warn">{profile.warning}</span></span>}
  </>;
}
