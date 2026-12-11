import type { Route } from "../../app/routes";
import Icon from "../../components/Icon";
import type { Team, TeamAgent, TeamPosition } from "../../types";
import { DelegateAppointmentButton } from "./DelegateAppointmentButton";
import type { PositionAction } from "./PositionDialogs";
import { RoleListRow } from "./RoleControls";

export default function TeamPositionRow({ team, position, agents, navigate, open, target }: {
  team: Team;
  position: TeamPosition;
  agents?: TeamAgent[];
  navigate: (route: Route) => void;
  open: (action: PositionAction) => void;
  target?: Route;
}) {
  const names = position.members.map(id => {
    const agent = agents?.find(candidate => candidate.id === id);
    if (!agent) return `不可用的智能体 · ${id.slice(0, 8)}`;
    return agent.archived ? `${agent.name}（已归档）` : agent.name;
  }).join("、");
  const members = agents ? names : `${position.members.length} 名成员`;
  const targetLabel = target?.view === "project" ? "打开项目" : "打开任务";
  return <RoleListRow role={position}
    meta={position.members.length ? <span className="truncate" title={members}>{members}</span> : <span className="badge warn">空缺</span>}
    actions={<>
      {target && <button type="button" className="btn ghost icon-button small" aria-label={`${targetLabel} ${position.name}`}
        title={targetLabel} onClick={() => navigate(target)}><Icon name="arrowRight" /></button>}
      <button type="button" className="btn ghost icon-button small" aria-label={`分配智能体到 ${position.name}`} title="分配智能体"
        onClick={() => open({ mode: "members", position })}><Icon name="userPlus" /></button>
      <DelegateAppointmentButton team={team} position={position} />
    </>}
    onEdit={() => open({ mode: "edit", position })}
    onOpenTemplate={template => navigate({ view: "role-template", templateId: template.id, initialTitle: template.template_name })} />;
}
