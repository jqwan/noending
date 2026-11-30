import { useEffect, useId, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { api } from "../../api";
import { Field, Modal } from "../../components/common";
import CustomSelect from "../../components/CustomSelect";
import { DetailFields, DetailLoading, DetailSection } from "../../components/DetailSection";
import DialogActions from "../../components/DialogActions";
import Icon from "../../components/Icon";
import Notice from "../../components/Notice";
import type { AgentHeartbeatSchedule, AgentHeartbeatSettings, AgentTool, SessionListItem } from "../../types";
import { sessionDisplayTitle } from "../sessions/sessionDisplay";

const terminalTools = new Set<AgentTool>(["codex", "claude_code", "pi", "antigravity"]);
const statusLabels = { dispatching: "投递状态待确认", sent: "已投递", skipped: "已跳过", failed: "投递失败" };

export default function AgentHeartbeat({ agentId, archived, sessions }: {
  agentId: string; archived: boolean; sessions: SessionListItem[];
}) {
  const [value, setValue] = useState<AgentHeartbeatSchedule | null>();
  const [error, setError] = useState("");
  const [attempt, setAttempt] = useState(0);
  const [editing, setEditing] = useState(false);
  const request = useRef(0);
  useEffect(() => {
    let active = true;
    function refresh() {
      const seq = ++request.current;
      setError("");
      void Promise.resolve().then(() => api.getAgentHeartbeat(agentId)).then(schedule => {
        if (active && seq === request.current) setValue(schedule);
      }).catch(failure => {
        if (active && seq === request.current) setError(String(failure));
      });
    }
    refresh();
    const subscription = listen<string>("agent-heartbeat-changed", ({ payload }) => {
      if (payload === agentId && active) refresh();
    }).catch(() => {});
    return () => { active = false; void subscription.then(stop => stop?.()); };
  }, [agentId, attempt]);
  const session = sessions.find(session => session.id === value?.settings.session_id);

  return <DetailSection sectionId="agent-heartbeat" label="智能体心跳" title={<><Icon name="refresh" />心跳</>}
    actions={value !== undefined && (!archived || value) && <button type="button" className="btn ghost icon-button small"
      aria-label="配置心跳" title="配置心跳" onClick={() => setEditing(true)}><Icon name="sliders" /></button>}>
    {error && <Notice tone="error">{error} <button type="button" className="btn small" onClick={() => setAttempt(count => count + 1)}>重试读取</button></Notice>}
    {value === undefined && !error && <DetailLoading>正在读取心跳…</DetailLoading>}
    {value === null && <p className="detail-empty">心跳已停用。</p>}
    {value && <DetailFields>
      <Field label="会话"><span>{session ? sessionDisplayTitle(session.title) : "所选会话已不可用"}</span></Field>
      <Field label="间隔"><span>{value.settings.interval_minutes} 分钟</span></Field>
      <Field label="下次心跳"><span>{archived ? "智能体已归档" : new Date(value.next_at * 1000).toLocaleString()}</span></Field>
      {value.last && <Field label="上次心跳">
        <span>{new Date(value.last.at * 1000).toLocaleString()} · {statusLabels[value.last.status]}</span>
        {value.last.detail && <span className="muted small">{value.last.detail}</span>}
      </Field>}
    </DetailFields>}
    {editing && <HeartbeatEditor initial={value?.settings} sessions={sessions} archived={archived}
      onClose={() => setEditing(false)} onSave={async settings => {
        const schedule = await api.setAgentHeartbeat(agentId, settings);
        ++request.current;
        setError("");
        setValue(schedule);
        setEditing(false);
      }} />}
  </DetailSection>;
}

function HeartbeatEditor({ initial, archived, sessions, onClose, onSave }: {
  initial?: AgentHeartbeatSettings; archived: boolean; sessions: SessionListItem[];
  onClose: () => void; onSave: (settings: AgentHeartbeatSettings | null) => Promise<void>;
}) {
  const id = useId();
  const [session, setSession] = useState(initial?.session_id ?? "");
  const [interval, setInterval] = useState(String(initial?.interval_minutes ?? 30));
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const options = sessions.filter(session => !session.archived_at && terminalTools.has(session.agent))
    .map(session => ({ value: session.id, label: sessionDisplayTitle(session.title) }));
  const minutes = Number(interval);
  const valid = !archived && options.some(option => option.value === session)
    && Number.isInteger(minutes) && minutes >= 5 && minutes <= 1440;
  async function save(settings: AgentHeartbeatSettings | null) {
    if (busy) return;
    setBusy(true);
    setError("");
    try { await onSave(settings); }
    catch (failure) { setError(String(failure)); }
    finally { setBusy(false); }
  }

  return <Modal title="配置智能体心跳" onClose={() => { if (!busy) onClose(); }}>
    {error && <Notice tone="error">{error}</Notice>}
    <p>桌面端在线时，按间隔唤醒所选会话检查待办。心跳可续接已关闭的会话，忙碌时跳过本轮。</p>
    <form className="agent-role-form" onSubmit={event => {
      event.preventDefault();
      if (valid) void save({ session_id: session, interval_minutes: minutes });
    }}>
      <span className="label bold">心跳会话</span>
      <CustomSelect ariaLabel="心跳会话" value={session} disabled={busy || archived || !options.length}
        placeholder={options.length ? "选择会话" : "请先在此智能体下开始对话"} options={options} onChange={setSession} />
      <label htmlFor={id} className="label bold">心跳间隔（分钟）</label>
      <input id={id} type="number" className="input" min={5} max={1440} step={1} value={interval}
        disabled={busy || archived} onChange={event => setInterval(event.target.value)} />
      <DialogActions>
        {initial && <button type="button" className="btn ghost" disabled={busy} onClick={() => void save(null)}>停用心跳</button>}
        <button type="button" className="btn" disabled={busy} onClick={onClose}>取消</button>
        <button type="submit" className="btn primary" disabled={busy || !valid}>保存心跳</button>
      </DialogActions>
    </form>
  </Modal>;
}
