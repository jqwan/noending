import { useId, useState } from "react";
import { api } from "../../api";
import { ActionDialog, ReadFailure } from "../../components/ActionDialog";
import AgentToolIcon from "../../components/AgentToolIcon";
import { SearchField } from "../../components/BoardToolbar";
import { DetailList, DetailLoading } from "../../components/DetailSection";
import DialogActions from "../../components/DialogActions";
import Icon from "../../components/Icon";
import { createReadResource } from "../../hooks/readResource";
import { useResourceRead } from "../../hooks/useResourceRead";
import type { RoleVersion, Team, TeamPosition } from "../../types";
import { rememberTeam } from "./teamResources";

const sessionsResource = createReadResource(() => api.listSessions(undefined, undefined, "unarchived"));
const PAGE_SIZE = 40;

export function DelegateAppointmentButton({ team, position }: { team: Team; position: TeamPosition }) {
  const [editing, setEditing] = useState<{ version: RoleVersion; seat: TeamPosition } | null>(null);
  const label = position.delegated_session_id ? "管理任命委托" : "委托任命";
  return <>
    <button type="button" className="btn ghost icon-button small" title={label} aria-label={`${label} · ${position.name}`}
      onClick={() => setEditing({ version: { id: team.id, revision: team.revision }, seat: position })}>
      <Icon name={position.delegated_session_id ? "shieldCheck" : "shield"} />
    </button>
    {editing && <ActionDialog title={`委托任命 · ${editing.seat.name}`} onClose={() => setEditing(null)}>
      {({ busy, onCancel, run }) => <DelegateForm position={editing.seat} busy={busy} onCancel={onCancel}
        onSave={sessionId => run(async () => {
          const updated = await api.changeTeam(editing.version, {
            action: "delegate_appointment", position_id: editing.seat.id, session_id: sessionId,
          });
          rememberTeam(updated);
        })} />}
    </ActionDialog>}
  </>;
}

function DelegateForm({ position, busy, onSave, onCancel }: {
  position: TeamPosition; busy: boolean; onSave: (id: string | null) => void; onCancel: () => void;
}) {
  const { value: sessions, error, retry } = useResourceRead(sessionsResource, "unarchived");
  const [query, setQuery] = useState("");
  const [limit, setLimit] = useState(PAGE_SIZE);
  const [selected, setSelected] = useState<string | null>(position.delegated_session_id ?? null);
  const radioGroup = useId();
  const term = query.trim().toLowerCase();
  const matches = sessions?.filter(session => !session.archived_at &&
    (session.id.toLowerCase().includes(term) || session.title?.toLowerCase().includes(term)));
  const current = position.delegated_session_id;
  const currentTitle = sessions?.find(session => session.id === current)?.title;
  return <>
    <div className="ui-form">
      <p className="small muted">受托会话可以任命这个职位的成员一次。</p>
      {current && <p className="small">当前受托会话 · {currentTitle ? `${currentTitle}（${current}）` : current}</p>}
      <SearchField label="搜索受托会话" placeholder="搜索会话标题或 ID" value={query} disabled={busy} dialogAutoFocus
        onChange={value => { setQuery(value); setLimit(PAGE_SIZE); }} />
      {error && <ReadFailure message={`读取会话失败。${error}`} retry={retry} />}
      {!matches && !error && <DetailLoading>正在读取会话…</DetailLoading>}
      {matches && (matches.length ? <DetailList label="可委托的会话">
        {matches.slice(0, limit).map(session => <label key={session.id} className="team-role-option member-selection-option" title={session.id}>
          <input type="radio" name={radioGroup} checked={selected === session.id} disabled={busy}
            onChange={() => setSelected(session.id)} />
          <AgentToolIcon agent={session.agent} size={16} />
          <span className="truncate">{session.title || "未命名会话"} · {session.id.slice(0, 8)}</span>
        </label>)}
        {matches.length > limit && <button type="button" className="btn ghost small" disabled={busy}
          onClick={() => setLimit(limit + PAGE_SIZE)}>显示更多会话</button>}
      </DetailList> : <p className="detail-empty">{term ? "没有匹配的会话。" : "当前没有可委托的会话。"}</p>)}
    </div>
    <DialogActions>
      {current && <button type="button" className="btn" disabled={busy} onClick={() => onSave(null)}>撤销委托</button>}
      <button type="button" className="btn" disabled={busy} onClick={onCancel}>取消</button>
      <button type="button" className="btn primary" disabled={busy || !selected || selected === current || !matches?.some(s => s.id === selected)}
        onClick={() => onSave(selected)}>{current ? "更换受托会话" : "确认委托"}</button>
    </DialogActions>
  </>;
}
