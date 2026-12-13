import type { Route } from "../../app/routes";
import { DetailSection } from "../../components/DetailSection";
import { PromptContent } from "./TeamPrompt";
import Icon from "../../components/Icon";
import type { Team, TeamAgent, TeamPosition } from "../../types";
import { appointmentName } from "./AppointmentDialogs";
import type { PositionAction } from "./PositionDialogs";
import { incompatiblePositions } from "./positionRules";
import { RoleListRow } from "./RoleControls";

export default function TeamPositionItem({ team, position, agents, navigate, open, target }: {
  team: Team;
  position: TeamPosition;
  agents?: TeamAgent[];
  navigate: (route: Route) => void;
  open: (action: PositionAction) => void;
  target?: Route;
}) {
  const member = position.members[0];
  const name = member && appointmentName(member, agents);
  const conflict = member && team.positions.some(other => incompatiblePositions(position.kind, other.kind) && other.members.includes(member));
  const targetLabel = target?.view === "project" ? "打开项目" : "打开任务";
  const vault = position.file_permissions?.vault ?? false;
  const permissions = <button type="button" className={`btn ghost icon-button small${vault ? " is-on" : ""}`}
    aria-haspopup="dialog" aria-label={`配置 ${position.name} 的档案权限（${vault ? "已开启" : "未开启"}）`}
    title={`NoEnding 档案权限 · ${vault ? "已开启" : "未开启"}`}
    onClick={() => open({ mode: "permissions", position })}><Icon name={vault ? "shieldCheck" : "shield"} /></button>;
  const holder = <>
    {name ? <span className="truncate" title={name}>{name}</span> : <span className="badge warn">空缺</span>}
    {conflict && <span className="badge warn">任命冲突</span>}
  </>;
  const appointment = member
    ? <button type="button" className="btn ghost icon-button small" aria-label={`罢免 ${position.name} 的现任智能体`} title="罢免智能体"
        onClick={() => open({ mode: "dismiss", position })}><Icon name="userMinus" /></button>
    : <button type="button" className="btn ghost icon-button small" aria-label={`任命智能体到 ${position.name}`} title="任命智能体"
        onClick={() => open({ mode: "appoint", position })}><Icon name="userPlus" /></button>;
  const edit = () => open({ mode: "edit", position });
  if (position.kind === "chief") {
    return <DetailSection sectionId="chief" label={position.name} defaultExpanded={false}
      title={<><Icon name="team" />{position.name}</>}
      actions={<>{holder}{permissions}{appointment}
        <button type="button" className="btn ghost icon-button small" aria-label={`编辑职位 ${position.name}`}
          title="编辑职位" onClick={edit}><Icon name="edit" /></button>
      </>}>
      {position.description && <p className="detail-description">{position.description}</p>}
      {position.prompt.trim() && <PromptContent label={`${position.name}提示词`} text={position.prompt} />}
      {!position.description && !position.prompt.trim() && <p className="detail-empty">尚未填写职位职责。</p>}
    </DetailSection>;
  }
  return <RoleListRow role={position} meta={holder}
    actions={<>
      {target && <button type="button" className="btn ghost icon-button small" aria-label={`${targetLabel} ${position.name}`}
        title={targetLabel} onClick={() => navigate(target)}><Icon name="arrowRight" /></button>}
      {permissions}{appointment}
    </>}
    onEdit={edit}
    onOpenTemplate={template => navigate({ view: "role-template", templateId: template.id, initialTitle: template.template_name })} />;
}
