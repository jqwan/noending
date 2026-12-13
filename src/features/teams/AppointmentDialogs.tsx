import { useId, useState } from "react";
import { api } from "../../api";
import { ActionDialog, ReadFailure } from "../../components/ActionDialog";
import { SearchField } from "../../components/BoardToolbar";
import { DetailList, DetailLoading } from "../../components/DetailSection";
import DialogActions from "../../components/DialogActions";
import { useResourceRead } from "../../hooks/useResourceRead";
import type { Team, TeamAgent, TeamEdit, TeamPosition } from "../../types";
import { incompatiblePositions, positionLabel, positionPermissions } from "./positionRules";
import { versionOf } from "./RoleControls";
import { rememberTeam, teamAgentsResource } from "./teamResources";

export type AppointmentAction =
  | { mode: "add-member" }
  | { mode: "remove-member"; id: string; name: string }
  | { mode: "appoint"; position: TeamPosition }
  | { mode: "dismiss"; position: TeamPosition }
  | { mode: "assign"; agent: TeamAgent };

type FormProps = { busy: boolean; onCancel: () => void; onSave: (edit: TeamEdit) => void };

export function AppointmentDialog({ team, action, onClose }: {
  team: Team; action: AppointmentAction; onClose: () => void;
}) {
  const titles = { "add-member": "添加团队成员", "remove-member": "移出团队", appoint: "任命智能体", dismiss: "罢免智能体", assign: "安排分工" };
  return <ActionDialog title={titles[action.mode]} onClose={onClose}>
    {({ busy, onCancel, run }) => {
      const props: FormProps = { busy, onCancel, onSave: edit => run(async () => {
        rememberTeam(await api.changeTeam(versionOf(team), edit));
      }) };
      switch (action.mode) {
        case "add-member": return <AgentPicker team={team} {...props} />;
        case "remove-member": return <>
          <p>将 {action.name} 移出团队？智能体档案、会话和已有记录都会保留。</p>
          <DialogActions>
            <button type="button" className="btn" disabled={busy} onClick={onCancel}>取消</button>
            <button type="button" className="btn danger" disabled={busy}
              onClick={() => props.onSave({ action: "remove_member", agent_id: action.id })}>确认移出</button>
          </DialogActions>
        </>;
        case "appoint": return <AgentPicker team={team} position={action.position} {...props} />;
        case "assign": return <AssignmentForm team={team} agent={action.agent} {...props} />;
        case "dismiss": return <DismissForm position={action.position} {...props} />;
      }
    }}
  </ActionDialog>;
}

export function appointmentName(id: string, agents?: TeamAgent[]) {
  const agent = agents?.find(candidate => candidate.id === id);
  if (!agent) return agents ? `不可用的智能体 · ${id.slice(0, 8)}` : id.slice(0, 8);
  return agent.archived ? `${agent.name}（已归档）` : agent.name;
}

function PermissionPreview({ position }: { position: TeamPosition }) {
  return <div className="ui-form appointment-preview">
    <strong>{positionLabel(position)}</strong>
    <p className="small muted">{positionPermissions[position.kind].description}</p>
    {position.file_permissions?.vault && <p className="small"><strong>NoEnding 档案权限已开启。</strong>任职者可通过自己档案项目的内嵌终端读写工作区数据库和所有智能体的档案。</p>}
  </div>;
}

function AgentPicker({ team, position, busy, onCancel, onSave }: FormProps & { team: Team; position?: TeamPosition }) {
  const { value: agents, error, retry } = useResourceRead(teamAgentsResource, "agents");
  const group = useId();
  const [selected, setSelected] = useState<string | null>(null);
  const [query, setQuery] = useState("");
  const term = query.trim().toLocaleLowerCase();
  const conflicts = new Map<string, string[]>();
  if (position) for (const other of team.positions) {
    if (!incompatiblePositions(position.kind, other.kind)) continue;
    for (const id of other.members) conflicts.set(id, [...(conflicts.get(id) ?? []), positionLabel(other)]);
  }
  const members = new Set(team.member_ids);
  const candidates = (agents ?? []).filter(agent => !agent.archived && (position || !members.has(agent.id)))
    .sort((left, right) => Number(members.has(right.id)) - Number(members.has(left.id)));
  const visible = candidates.filter(agent => [agent.name, agent.id, agent.specialty].some(text => text?.toLocaleLowerCase().includes(term)));
  const nameCounts = new Map<string, number>();
  for (const agent of candidates) nameCounts.set(agent.name, (nameCounts.get(agent.name) ?? 0) + 1);
  const chosen = candidates.find(agent => agent.id === selected);
  const canSubmit = chosen && !position?.members.length && !conflicts.has(chosen.id);
  return <>
    <div className="ui-form">
      {position && <PermissionPreview position={position} />}
      {error && <ReadFailure message={`读取智能体失败。${error}`} retry={retry} />}
      {!agents && !error && <DetailLoading>正在读取智能体…</DetailLoading>}
      {agents && <>
        <SearchField label="搜索智能体" placeholder="名称、职业专长或 ID" value={query} onChange={setQuery} disabled={busy} dialogAutoFocus />
        {visible.length > 0 && <DetailList label={position ? "任命人选" : "可添加的智能体"}>
          {visible.map(agent => {
            const current = conflicts.get(agent.id);
            const name = nameCounts.get(agent.name) === 1 ? agent.name : `${agent.name} · ${agent.id.slice(0, 8)}`;
            return <div key={agent.id} className="appointment-candidate">
              <label className="member-selection-option">
                <input type="radio" name={group} checked={selected === agent.id} disabled={busy || Boolean(current)}
                  aria-label={name} onChange={() => setSelected(agent.id)} />
                <span>{name}{agent.specialty && <span className="member-specialty small muted">{agent.specialty}</span>}</span>
                {position && !members.has(agent.id) && <span className="badge">团队外</span>}
              </label>
              {current && <p className="small muted">互斥职位 · {current.join("、")}。请从成员的「安排分工」调任。</p>}
            </div>;
          })}
        </DetailList>}
        {!visible.length && <p className="detail-empty">{term ? "没有匹配的智能体。" : position ? "当前没有任命人选。" : "暂无可添加的智能体。"}</p>}
        {chosen && <p className="small muted" role="status">已选 {chosen.name}{(nameCounts.get(chosen.name) ?? 0) > 1 && ` · ${chosen.id.slice(0, 8)}`}
          {position && !members.has(chosen.id) && "，任命后将自动加入团队。"}
        </p>}
      </>}
    </div>
    <DialogActions>
      <button type="button" className="btn" disabled={busy} onClick={onCancel}>取消</button>
      <button type="button" className="btn primary" disabled={busy || !canSubmit} onClick={() => {
        if (!canSubmit) return;
        onSave(position ? { action: "appoint", agent_id: chosen.id, position_id: position.id } : { action: "add_member", agent_id: chosen.id });
      }}>{position ? "确认任命" : "添加成员"}</button>
    </DialogActions>
  </>;
}

function DismissForm({ position, busy, onCancel, onSave }: FormProps & { position: TeamPosition }) {
  const { value: agents } = useResourceRead(teamAgentsResource, "agents");
  const selected = position.members[0];
  return <>
    <div className="ui-form">
      <strong>{positionLabel(position)}</strong>
      {selected && <p>解除 {appointmentName(selected, agents)} 的这项任命，保留团队成员身份。</p>}
      {position.file_permissions?.vault && <p className="small muted">此职位的档案权限将保留给下任。原任职者仍可能通过档案项目或其他现职获得权限。</p>}
    </div>
    <DialogActions>
      <button type="button" className="btn" disabled={busy} onClick={onCancel}>取消</button>
      <button type="button" className="btn danger" disabled={busy || !selected} onClick={() => {
        if (selected) onSave({ action: "dismiss", agent_id: selected, position_id: position.id });
      }}>确认罢免</button>
    </DialogActions>
  </>;
}

function AssignmentForm({ team, agent, busy, onCancel, onSave }: FormProps & { team: Team; agent: TeamAgent }) {
  const group = useId();
  const [destination, setDestination] = useState<TeamPosition | null>(null);
  const [selected, setSelected] = useState<string[]>([]);
  const [query, setQuery] = useState("");
  const term = query.trim().toLocaleLowerCase();
  const current = team.positions.filter(position => position.members.includes(agent.id));
  const available = team.positions.filter(position => !position.members.length && positionLabel(position).toLocaleLowerCase().includes(term));
  const isRequired = (position: TeamPosition) => destination !== null && incompatiblePositions(position.kind, destination.kind);
  const canAssign = !agent.archived && destination && current.every(position => !isRequired(position) || selected.includes(position.id));
  const transfer = selected.length > 0;
  return <>
    <div className="ui-form assignment-form">
      <strong>{agent.name}</strong>
      <SearchField label="搜索目标职位" placeholder="按项目、任务或职位名称搜索" value={query} onChange={setQuery} disabled={busy} dialogAutoFocus />
      {available.length ? <DetailList label="空缺目标职位">
        {available.map(position => <label key={position.id} className="member-selection-option">
          <input type="radio" name={group} checked={position.id === destination?.id} disabled={busy}
            onChange={() => { setDestination(position); setSelected([]); }} />
          {positionLabel(position)}
        </label>)}
      </DetailList> : <p className="detail-empty">{term ? "没有匹配的空缺职位。" : "当前没有空缺职位。"}</p>}
      {destination && <PermissionPreview position={destination} />}
      {destination && current.length > 0 && <>
        <strong>现任职位</strong>
        <DetailList label="原职位">
          {current.map(position => <label key={position.id} className="member-selection-option">
            <input type="checkbox" checked={selected.includes(position.id)} disabled={busy} onChange={event => {
              setSelected(event.target.checked ? [...selected, position.id] : selected.filter(id => id !== position.id));
            }} />
            {positionLabel(position)}{position.file_permissions?.vault && <span className="badge accent">档案权限</span>}
            {isRequired(position) && <span className="badge warn">互斥，须卸任</span>}
          </label>)}
        </DetailList>
        <p className="small muted">{current.some(isRequired)
          ? "请勾选全部互斥职位，确认后将同时卸任。"
          : "直接任命可兼任，勾选要卸任的职位可调任。"}</p>
      </>}
    </div>
    <DialogActions>
      <button type="button" className="btn" disabled={busy} onClick={onCancel}>取消</button>
      <button type="button" className="btn primary" disabled={busy || !canAssign} onClick={() => {
        if (!canAssign || !destination) return;
        onSave(transfer ? { action: "transfer", agent_id: agent.id,
          from_position_ids: current.filter(position => selected.includes(position.id)).map(position => position.id), to_position_id: destination.id }
          : { action: "appoint", position_id: destination.id, agent_id: agent.id });
      }}>{transfer ? "确认调任" : "确认任命"}</button>
    </DialogActions>
  </>;
}
