import "./agents.css";
import type { AgentBoardProfile } from "../../types";

export interface AgentBoardDetails {
  profile: AgentBoardProfile;
}

export default function AgentBoardSummary({ details }: { details?: AgentBoardDetails }) {
  const warning = details?.profile.warning;
  return warning ? <span className="badge warn">{warning}</span> : null;
}
