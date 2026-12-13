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
  | { mode: "appoint"; position: TeamPosition }
  | { mode: "dismiss"; position: TeamPosition }
  | { mode: "transfer"; agent: TeamAgent };

type FormProps = { busy: boolean; onCancel: () => void; onSave: (edit: TeamEdit) => void };

export function AppointmentDialog({ team, action, onClose }: {
  team: Team; action: AppointmentAction; onClose: () => void;
}) {
  const titles = { appoint: "任命智能体", dismiss: "罢免智能体", transfer: "调任智能体" };
  return <ActionDialog wide={action.mode === "transfer"} title={titles[action.mode]} onClose={onClose}>
    {({ busy, onCancel, run }) => {
      const props: FormProps = { busy, onCancel, onSave: edit => run(async () => {
        rememberTeam(await api.changeTeam(versionOf(team), edit));
      }) };
      switch (action.mode) {
        case "appoint": return <AppointForm team={team} position={action.position} {...props} />;
        case "transfer": return <TransferForm team={team} agent={action.agent} {...props} />;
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
  return <div className="ui-form">
    <strong>就任后的职位权限</strong>
    <p className="small">{positionLabel(position)}</p>
    <p className="small muted">{positionPermissions[position.kind].description}</p>
    {position.file_permissions?.vault && <p className="small"><strong>NoEnding 档案权限已开启。</strong>任职者可通过自己档案项目的内嵌终端读写工作区数据库和所有智能体的档案。</p>}
  </div>;
}

function AppointForm({ team, position, busy, onCancel, onSave }: FormProps & { team: Team; position: TeamPosition }) {
  const { value: agents, error, retry } = useResourceRead(teamAgentsResource, "agents");
  const group = useId();
  const [selected, setSelected] = useState<string | null>(null);
  const [query, setQuery] = useState("");
  const term = query.trim().toLocaleLowerCase();
  const conflicts = new Map<string, string[]>();
  for (const other of team.positions) {
    if (!incompatiblePositions(position.kind, other.kind)) continue;
    for (const id of other.members) conflicts.set(id, [...(conflicts.get(id) ?? []), positionLabel(other)]);
  }
  const candidates = (agents ?? []).filter(agent => !agent.archived);
  const visible = candidates.filter(agent => agent.name.toLocaleLowerCase().includes(term) || agent.id.toLowerCase().includes(term));
  const nameCounts = new Map<string, number>();
  for (const agent of candidates) nameCounts.set(agent.name, (nameCounts.get(agent.name) ?? 0) + 1);
  const chosen = candidates.find(agent => agent.id === selected);
  const canAppoint = chosen && !position.members.length && !conflicts.has(chosen.id);
  return <>
    <div className="ui-form">
      <PermissionPreview position={position} />
      {error && <ReadFailure message={`读取智能体失败。${error}`} retry={retry} />}
      {!agents && !error && <DetailLoading>正在读取智能体…</DetailLoading>}
      {agents && <>
        <SearchField label="搜索智能体" placeholder="按名称或 ID 搜索智能体" value={query} onChange={setQuery} disabled={busy} dialogAutoFocus />
        {visible.length > 0 && <DetailList label="任命人选">
          {visible.map(agent => {
            const current = conflicts.get(agent.id);
            const name = nameCounts.get(agent.name) === 1 ? agent.name : `${agent.name} · ${agent.id.slice(0, 8)}`;
            return <div key={agent.id} className="appointment-candidate">
              <label className="team-role-option member-selection-option">
                <input type="radio" name={group} checked={selected === agent.id} disabled={busy || Boolean(current)}
                  onChange={() => setSelected(agent.id)} />
                {name}
              </label>
              {current && <p className="small muted">互斥职位 · {current.join("、")}。可从团队成员发起调任。</p>}
            </div>;
          })}
        </DetailList>}
        {!visible.length && <p className="detail-empty">{term ? "没有匹配的智能体。" : "当前没有任命人选。"}</p>}
        {chosen && <p className="small muted" role="status">已选 {chosen.name}{(nameCounts.get(chosen.name) ?? 0) > 1 && ` · ${chosen.id.slice(0, 8)}`}</p>}
      </>}
    </div>
    <DialogActions>
      <button type="button" className="btn" disabled={busy} onClick={onCancel}>取消</button>
      <button type="button" className="btn primary" disabled={busy || !canAppoint} onClick={() => {
        if (canAppoint) onSave({ action: "appoint", agent_id: chosen.id, position_id: position.id });
      }}>确认任命</button>
    </DialogActions>
  </>;
}

function DismissForm({ position, busy, onCancel, onSave }: FormProps & { position: TeamPosition }) {
  const { value: agents } = useResourceRead(teamAgentsResource, "agents");
  const selected = position.members[0];
  return <>
    <div className="ui-form">
      <strong>{positionLabel(position)}</strong>
      {selected && <p>解除 {appointmentName(selected, agents)} 的这项任命。此席位将空缺。</p>}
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

function TransferForm({ team, agent, busy, onCancel, onSave }: FormProps & { team: Team; agent: TeamAgent }) {
  const group = useId();
  const [destination, setDestination] = useState<TeamPosition | null>(null);
  const [selected, setSelected] = useState<string[]>([]);
  const [query, setQuery] = useState("");
  const term = query.trim().toLocaleLowerCase();
  const current = team.positions.filter(position => position.members.includes(agent.id));
  const available = team.positions.filter(position => !position.members.length && positionLabel(position).toLocaleLowerCase().includes(term));
  const isRequired = (position: TeamPosition) => destination !== null && incompatiblePositions(position.kind, destination.kind);
  const canTransfer = !agent.archived && destination && selected.length > 0
    && current.every(position => !isRequired(position) || selected.includes(position.id));
  return <>
    <div className="ui-form">
      <strong>{agent.name}</strong>
      <SearchField label="搜索目标职位" placeholder="搜索空缺职位" value={query} onChange={setQuery} disabled={busy} dialogAutoFocus />
      {available.length ? <DetailList label="空缺目标职位">
        {available.map(position => <label key={position.id} className="team-role-option member-selection-option">
          <input type="radio" name={group} checked={position.id === destination?.id} disabled={busy}
            onChange={() => { setDestination(position); setSelected([]); }} />
          {positionLabel(position)}
        </label>)}
      </DetailList> : <p className="detail-empty">{term ? "没有匹配的空缺职位。" : "当前没有空缺职位。"}</p>}
      {destination && <>
        <PermissionPreview position={destination} />
        <strong>选择要卸任的原职位</strong>
        <DetailList label="原职位">
          {current.map(position => <label key={position.id} className="team-role-option member-selection-option">
            <input type="checkbox" checked={selected.includes(position.id)} disabled={busy} onChange={event => {
              setSelected(event.target.checked ? [...selected, position.id] : selected.filter(id => id !== position.id));
            }} />
            {positionLabel(position)}{position.file_permissions?.vault && <span className="badge accent">档案权限</span>}
            {isRequired(position) && <span className="badge warn">互斥，须卸任</span>}
          </label>)}
        </DetailList>
        <p className="small muted">勾选的原职位将空缺。可兼任的职位可继续保留。</p>
      </>}
    </div>
    <DialogActions>
      <button type="button" className="btn" disabled={busy} onClick={onCancel}>取消</button>
      <button type="button" className="btn primary" disabled={busy || !canTransfer} onClick={() => {
        if (canTransfer && destination) onSave({ action: "transfer", agent_id: agent.id,
          from_position_ids: current.filter(position => selected.includes(position.id)).map(position => position.id), to_position_id: destination.id });
      }}>确认调任</button>
    </DialogActions>
  </>;
}
