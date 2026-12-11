import type { Route } from "../../app/routes";
import Icon from "../../components/Icon";
import type { Team, TeamAgent, TeamPosition } from "../../types";
import { appointmentName } from "./AppointmentDialogs";
import type { PositionAction } from "./PositionDialogs";
import { incompatiblePositions } from "./positionRules";
import { RoleListRow } from "./RoleControls";

export default function TeamPositionRow({ team, position, agents, navigate, open, target }: {
  team: Team;
  position: TeamPosition;
  agents?: TeamAgent[];
  navigate: (route: Route) => void;
  open: (action: PositionAction) => void;
  target?: Route;
}) {
  const member = position.members[0];
  const name = member && appointmentName(member, agents);
  const pending = position.pending_members.length;
  const conflict = member && team.positions.some(other => incompatiblePositions(position.kind, other.kind) && other.members.includes(member));
  const targetLabel = target?.view === "project" ? "打开项目" : "打开任务";
  return <RoleListRow role={position}
    meta={<>
      {name ? <span className="truncate" title={name}>{name}</span> : <span className="badge warn">空缺</span>}
      {conflict && <span className="badge warn">任命冲突</span>}
      {pending > 0 && <span className="badge warn">历史名单（{pending}）</span>}
    </>}
    actions={<>
      {target && <button type="button" className="btn ghost icon-button small" aria-label={`${targetLabel} ${position.name}`}
        title={targetLabel} onClick={() => navigate(target)}><Icon name="arrowRight" /></button>}
      {member ? <button type="button" className="btn ghost icon-button small" aria-label={`罢免 ${position.name} 的现任智能体`} title="罢免智能体"
        onClick={() => open({ mode: "dismiss", position })}><Icon name="userMinus" /></button>
        : <button type="button" className="btn ghost icon-button small" aria-label={`任命智能体到 ${position.name}`} title="任命智能体"
          onClick={() => open({ mode: "appoint", position })}><Icon name="userPlus" /></button>}
      {pending > 0 && <button type="button" className="btn ghost icon-button small" aria-label={`处理 ${position.name} 的历史名单`}
        title="处理历史任命" onClick={() => open({ mode: "pending", position })}><Icon name="info" /></button>}
    </>}
    onEdit={() => open({ mode: "edit", position })}
    onOpenTemplate={template => navigate({ view: "role-template", templateId: template.id, initialTitle: template.template_name })} />;
}
