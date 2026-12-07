import { useEffect, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { api } from "../../api";
import { ActionDialog, ReadFailure } from "../../components/ActionDialog";
import CustomSelect from "../../components/CustomSelect";
import { DetailList, DetailListRow, DetailLoading, DetailSection } from "../../components/DetailSection";
import Icon from "../../components/Icon";
import { showToast } from "../../components/Toast";
import { useResourceRead } from "../../hooks/useResourceRead";
import type { AgentHeartbeat, SessionListItem } from "../../types";
import { agentHeartbeats } from "../schedules/resources";
import { IconAction, ScheduleForm, ScheduleTiming } from "../schedules/ScheduleForm";
import { sessionDisplayTitle } from "../sessions/sessionDisplay";
import { useTerminalResumeStates } from "../sessions/useTerminalResumeStates";

export default function AgentHeartbeats({ agentId, archived, sessions }: {
  agentId: string;
  archived: boolean;
  sessions: SessionListItem[];
}) {
  const candidates = archived ? [] : sessions.filter(session => !session.archived_at);
  const states = useTerminalResumeStates(candidates.map(session => session.id));
  const eligible = candidates.filter(session => states[session.id]?.available);
  const checking = candidates.some(session => !states[session.id]);
  const read = useResourceRead(agentHeartbeats, agentId);
  const [editor, setEditor] = useState<{ schedule?: AgentHeartbeat } | null>(null);
  const [changing, setChanging] = useState<ReadonlySet<string>>(() => new Set());

  useEffect(() => {
    let listening = true;
    const subscription = listen<string>("session-schedules-changed", ({ payload }) => {
      if (listening && sessions.some(session => session.id === payload)) {
        void agentHeartbeats.refresh(agentId).catch(() => {});
      }
    }).catch(() => {});
    return () => {
      listening = false;
      void subscription.then(stop => stop?.());
    };
  }, [agentId, sessions]);

  const sessionName = (id: string) => sessionDisplayTitle(sessions.find(session => session.id === id)?.title);
  const refresh = () => agentHeartbeats.refresh(agentId).catch(read.retry);

  async function toggle(schedule: AgentHeartbeat) {
    const enable = schedule.next_at === null;
    setChanging(current => new Set(current).add(schedule.id));
    try {
      await api.setSessionScheduleEnabled(schedule.session_id, schedule.id, enable);
    } catch (failure) {
      showToast(`${enable ? "启用" : "暂停"}心跳失败：${String(failure)}`);
    } finally {
      await refresh();
      setChanging(current => {
        const remaining = new Set(current);
        remaining.delete(schedule.id);
        return remaining;
      });
    }
  }

  return <>
    <DetailSection sectionId="agent-heartbeats" label="心跳设置"
      title={<><Icon name="pulse" /><span>心跳设置</span></>}
      actions={!archived && <IconAction label="新建心跳" icon="plus"
        disabled={!eligible.length} onClick={() => setEditor({})} />}>
      {read.error && <ReadFailure message={read.error} retry={read.retry} />}
      {!read.value && !read.error && <DetailLoading>正在读取心跳…</DetailLoading>}
      {read.value?.length === 0 && <p className="detail-empty">尚未设置心跳。</p>}
      {!archived && !checking && !eligible.length && <p className="detail-empty">设置心跳需要一个可在内嵌终端续接的档案会话。</p>}
      {!!read.value?.length && <DetailList label="已设置的心跳" compact>
        {read.value.map(schedule => {
          const title = sessionName(schedule.session_id);
          const enabled = schedule.next_at !== null;
          const busy = changing.has(schedule.id);
          return <DetailListRow key={schedule.id} icon={<Icon name="pulse" />} title={title}
            openLabel={`编辑${title}的心跳`}
            onOpen={archived ? undefined : () => setEditor({ schedule })}
            description={<ScheduleTiming schedule={schedule} />}
            actions={!archived && <IconAction label={`${enabled ? "暂停" : "启用"}${title}的心跳`}
              icon={enabled ? "pause" : "play"}
              disabled={busy || schedule.finished || (!enabled && !eligible.some(session => session.id === schedule.session_id))}
              onClick={() => void toggle(schedule)} />} />;
        })}
      </DetailList>}
    </DetailSection>
    {!archived && editor && <HeartbeatEditor schedule={editor.schedule}
      sessionName={sessionName} eligible={eligible} onClose={() => setEditor(null)} onSaved={() => void refresh()} />}
  </>;
}

function HeartbeatEditor({ schedule, sessionName, eligible, onClose, onSaved }: {
  schedule?: AgentHeartbeat;
  sessionName: (id: string) => string;
  eligible: SessionListItem[];
  onClose: () => void;
  onSaved: () => void;
}) {
  const [target, setTarget] = useState("");
  const selected = schedule?.session_id ?? eligible.find(session => session.id === target)?.id;
  return <ActionDialog title={schedule ? "编辑心跳" : "新建心跳"} onClose={onClose}>
    {({ busy, onCancel, run }) => <ScheduleForm kind="heartbeat" initial={schedule?.definition}
      busy={busy} onCancel={onCancel} activeSchedule={!schedule || schedule.next_at !== null} submitDisabled={!selected}
      leadingFields={<div className="dialog-field">
        <span className="label bold">接收会话</span>
        {schedule ? <span>{sessionName(schedule.session_id)}</span> :
          <CustomSelect ariaLabel="接收会话" value={selected ?? ""} placeholder="选择档案会话" disabled={busy}
            onChange={setTarget} options={eligible.map(session => ({ value: session.id, label: sessionName(session.id) }))} />}
      </div>}
      onSave={definition => {
        if (!selected) return;
        run(async () => {
          await api.saveSessionSchedule(selected, schedule?.id ?? null, definition, null);
          onSaved();
        });
      }}>
      <p className="muted small">定期检查的事项见 <code>HEARTBEAT.md</code>。</p>
    </ScheduleForm>}
  </ActionDialog>;
}
