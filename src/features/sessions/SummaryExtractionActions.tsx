import { useWriteIntent } from "../../hooks/useWriteIntent";
import { useEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { notifyDataChanged } from "../../app/routes";
import { api } from "../../api";
import CustomSelect from "../../components/CustomSelect";
import DialogActions from "../../components/DialogActions";
import Icon from "../../components/Icon";
import Notice from "../../components/Notice";
import { showToast } from "../../components/Toast";
import { Modal } from "../../components/common";
import { sessionDisplayTitle } from "./sessionDisplay";
import "./summaryExtraction.css";

type Mode = "update" | "regenerate";

type Target = { id: string; targetProject: string | null; archived: boolean };
const SELF = "self";

export default function SummaryExtractionActions({ pending, ...target }: Target & { pending: boolean }) {
  const [mode, setMode] = useState<Mode | null>(null);
  return <>
    <button type="button" className="btn ghost icon-button small" aria-label="重新生成" title="重新生成"
      onClick={() => setMode("regenerate")}><Icon name="refresh" /></button>
    {pending && <button type="button" className="btn primary icon-button small" aria-label="更新摘要" title="更新摘要"
      onClick={() => setMode("update")}><Icon name="spark" /></button>}
    {mode && createPortal(<DelegationDialog {...target} mode={mode} upToDate={mode === "update" && !pending}
      onClose={() => setMode(null)} />, document.body)}
  </>;
}

// 选项随本次弹窗读取；切换项目时不展示上一个项目的会话。
function useDialogRead<T>(key: string, read: (key: string) => Promise<T>) {
  const [result, setResult] = useState<{ key: string; data?: T; error?: string }>();
  const [attempt, setAttempt] = useState(0);
  useEffect(() => {
    if (!key) return;
    let active = true;
    read(key).then(data => { if (active) setResult({ key, data }); })
      .catch(e => { if (active) setResult({ key, error: String(e) }); });
    return () => { active = false; };
  }, [key, read, attempt]);
  return { ...(result?.key === key ? result : undefined), retry: () => { setResult(undefined); setAttempt(n => n + 1); } };
}

function DelegationDialog({ id, targetProject, archived, mode, upToDate, onClose }: Target & {
  mode: Mode; upToDate: boolean; onClose: () => void;
}) {
  const [projectId, setProjectId] = useState("");
  const [sessionId, setSessionId] = useState("");
  const [sendError, setSendError] = useState("");
  const [sending, setSending] = useState(false);
  const pending = useRef(false);
  const sendIntent = useWriteIntent();
  const projects = useDialogRead("projects", api.listProjectCards);
  const sourceProject = projects.data?.find(p => p.id === targetProject);
  const active = sourceProject?.visibility === "normal" && targetProject !== "noending-system";
  const allowSelf = !archived && (targetProject === null || active);
  const agents = (projects.data ?? []).filter(p => active && p.is_agent && p.visibility === "normal"
    && (!sourceProject?.is_agent || p.id === targetProject));
  const projectOptions = [
    ...(allowSelf ? [{ value: SELF, label: "本会话", icon: "chat" }] : []),
    ...agents.map(p => ({ value: p.id, label: p.name, icon: "spark" })),
  ];
  const sessions = useDialogRead(agents.some(p => p.id === projectId) ? projectId : "", api.listSessions);
  const options = (sessions.data ?? []).filter(s => s.id !== id && !s.archived_at).map(s => ({ value: s.id, label: sessionDisplayTitle(s.title) }));
  const titles = new Set<string>();
  const duplicates = new Set<string>();
  for (const { label } of options) {
    if (titles.has(label)) duplicates.add(label);
    titles.add(label);
  }
  const recipient = projectId === SELF && allowSelf ? { value: id, label: "本会话" } : options.find(s => s.value === sessionId);
  const source = projects.error ? projects : sessions;
  const action = mode === "regenerate" ? "重新生成" : "增量更新";
  const send = async () => {
    if (pending.current || upToDate || !recipient) return;
    pending.current = true;
    setSending(true);
    setSendError("");
    try {
      await sendIntent([id, mode, recipient.value], requestId => api.sendSummaryDelegation(id, mode, recipient.value, requestId));
      notifyDataChanged([]);
      showToast(`提取请求已发至「${recipient.label}」的信箱`);
      onClose();
    } catch (e) {
      setSendError(String(e));
    } finally {
      pending.current = false;
      setSending(false);
    }
  };
  return <Modal title={`${action}会话摘要`} onClose={onClose} closeDisabled={sending}>
    <div className="ui-form">
      <div className="small muted">{mode === "update"
        ? "收件会话将根据新消息更新摘要。"
        : "收件会话将根据完整历史重新生成摘要。"}</div>
      <div className="summary-recipients">
        <div className="dialog-field"><span className="label">提取方</span>
          <CustomSelect value={projectId} ariaLabel="提取方" options={projectOptions}
            disabled={sending || !projectOptions.length} placeholder={projects.data ? projectOptions.length ? "选择本会话或智能体" : "暂无可选会话" : projects.error ? "项目读取失败" : "正在读取项目…"}
            onChange={next => { setProjectId(next); setSessionId(""); setSendError(""); }} />
        </div>
        {projectId !== SELF && <div className="dialog-field"><span className="label">收件会话</span>
          <CustomSelect value={sessionId} ariaLabel="收件会话" disabled={sending || !options.length}
            options={options.map(s => duplicates.has(s.label) ? { ...s, label: `${s.label} · ${s.value.slice(0, 8)}` } : s)}
            placeholder={!projectId ? "请先选择提取方" : sessions.error ? "会话读取失败" : !sessions.data ? "正在读取会话…" : options.length ? "选择会话" : "暂无其他会话"}
            onChange={next => { setSessionId(next); setSendError(""); }} />
        </div>}
      </div>
      {upToDate && <Notice tone="info">摘要已是最新，无需发送更新请求。</Notice>}
      {source.error && <Notice>{source.error} <button type="button" className="btn small ghost" onClick={source.retry}>重试读取</button></Notice>}
      {sendError && <Notice>{sendError}</Notice>}
    </div>
    <DialogActions>
      <button type="button" className="btn ghost" disabled={sending} onClick={onClose}>取消</button>
      <button type="button" className="btn primary" disabled={upToDate || sending || !recipient}
        onClick={send}>{sending ? "发送中…" : "发送提取请求"}</button>
    </DialogActions>
  </Modal>;
}
