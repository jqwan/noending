import { useWriteIntent } from "../../hooks/useWriteIntent";
import { useEffect, useId, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { notifyDataChanged } from "../../app/routes";
import { api } from "../../api";
import CustomSelect from "../../components/CustomSelect";
import DialogActions from "../../components/DialogActions";
import Icon from "../../components/Icon";
import Notice from "../../components/Notice";
import { showToast } from "../../components/Toast";
import { Modal } from "../../components/common";
import { AGENT_TOOL_LABELS } from "../../types";
import { sessionDisplayTitle } from "./sessionDisplay";
import "./summaryExtraction.css";

const summaryNames = { project: "项目摘要", session: "会话摘要", task: "任务摘要" };
type Kind = keyof typeof summaryNames;
type Mode = "update" | "regenerate";

export default function SummaryExtractionActions({ kind, id, showUpdate, showRegenerate = true,
  disableRegenerate = false, disabled, statusError, busy, running, onBackground }: {
  kind: Kind;
  id: string;
  showUpdate: boolean;
  showRegenerate?: boolean;
  disableRegenerate?: boolean;
  disabled: boolean;
  statusError: string | null;
  busy: Mode | false | null;
  running: boolean;
  onBackground: (regenerate: boolean) => Promise<void>;
}) {
  const [mode, setMode] = useState<Mode | null>(null);
  const regenerating = busy === "regenerate" || (running && !busy);
  return <>
    {showRegenerate && <button type="button" className="btn ghost icon-button small" aria-label="重新生成"
      title={statusError ? "无法读取更新状态" : regenerating ? "重新生成中…" : "重新生成"} disabled={disabled || disableRegenerate}
      onClick={() => setMode("regenerate")}><Icon name="refresh" className={regenerating ? "spinning" : ""} /></button>}
    {showUpdate && <button type="button" className="btn primary icon-button small" aria-label="更新摘要"
      title={statusError ? "无法读取更新状态" : busy === "update" || running ? "更新中…" : "更新摘要"} disabled={disabled}
      onClick={() => setMode("update")}><Icon name="spark" className={busy === "update" || running ? "spinning" : ""} /></button>}
    {mode && createPortal(<ExtractionDialog kind={kind} id={id} mode={mode}
      disabled={disabled || (mode === "regenerate" ? disableRegenerate || !showRegenerate : !showUpdate)}
      onClose={() => setMode(null)} onBackground={() => { setMode(null); void onBackground(mode === "regenerate"); }} />, document.body)}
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

function ExtractionDialog({ kind, id, mode, disabled, onClose, onBackground }: {
  kind: Kind; id: string; mode: Mode; disabled: boolean; onClose: () => void; onBackground: () => void;
}) {
  const [method, setMethod] = useState<"background" | "mail">("background");
  const [projectId, setProjectId] = useState("");
  const [sessionId, setSessionId] = useState("");
  const [sendError, setSendError] = useState("");
  const [sending, setSending] = useState(false);
  const pending = useRef(false);
  const sendIntent = useWriteIntent();
  const methodId = useId();
  const settings = useDialogRead("settings", api.getExtractionSettings);
  const tool = settings.data?.tool;
  const mail = method === "mail" || tool === "none";
  const projects = useDialogRead(mail ? "projects" : "", api.listProjectCards);
  const projectOptions = (projects.data ?? []).filter(p => p.visibility === "normal").map(p => ({
    value: p.id, label: p.name, icon: p.is_agent ? "spark" : "project",
  }));
  const sessions = useDialogRead(mail && projectOptions.some(p => p.value === projectId) ? projectId : "", api.listSessions);
  const options = (sessions.data ?? []).map(s => ({ value: s.id, label: sessionDisplayTitle(s.title) }));
  const titles = new Set<string>();
  const duplicates = new Set<string>();
  for (const { label } of options) {
    if (titles.has(label)) duplicates.add(label);
    titles.add(label);
  }
  const recipient = options.find(s => s.value === sessionId);
  const source = mail ? projects.error ? projects : sessions : settings;
  const action = mode === "regenerate" ? "重新生成" : "增量更新";
  const runtime = settings.data?.runtime;
  const backgroundSummary = tool === "none" ? "后台提取已停用，可在设置中启用。"
    : tool ? [`使用 ${AGENT_TOOL_LABELS[tool]}`, runtime?.provider, runtime?.model || "默认模型", runtime?.effort].filter(Boolean).join(" · ")
    : settings.error ? "后台配置读取失败" : "正在读取后台配置…";
  const close = () => { if (!pending.current) onClose(); };
  const send = async () => {
    if (pending.current || disabled || !recipient) return;
    pending.current = true;
    setSending(true);
    setSendError("");
    try {
      await sendIntent([kind,id,mode,recipient.value], requestId => api.sendSummaryDelegation(kind,id,mode,recipient.value,requestId));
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
  return <Modal title={`${action}${summaryNames[kind]}`} onClose={close}>
    <div className="ui-form">
      <div className="summary-extraction-methods" role="radiogroup" aria-label="提取方式">
        <label className="summary-method">
          <input type="radio" name="summary-method" aria-label="后台提取" aria-describedby={`${methodId}-background`} checked={!mail} disabled={sending || tool === "none"}
            onChange={() => { setMethod("background"); setSendError(""); }} />
          <span><strong>后台提取</strong><small id={`${methodId}-background`}>{backgroundSummary}</small></span>
        </label>
        <label className="summary-method">
          <input type="radio" name="summary-method" aria-label="发信给会话" aria-describedby={`${methodId}-mail`} checked={mail} disabled={sending}
            onChange={() => setMethod("mail")} />
          <span><strong>发信给会话</strong><small id={`${methodId}-mail`}>由指定会话查信、提取并提交摘要</small></span>
        </label>
      </div>
      {mail && <div className="summary-recipients">
        <div className="dialog-field"><span className="label">收件项目</span>
          <CustomSelect value={projectId} ariaLabel="收件项目" options={projectOptions}
            disabled={sending || !projectOptions.length} placeholder={projects.data ? projectOptions.length ? "选择项目" : "暂无可选项目" : projects.error ? "项目读取失败" : "正在读取项目…"}
            onChange={next => { setProjectId(next); setSessionId(""); setSendError(""); }} />
        </div>
        <div className="dialog-field"><span className="label">收件会话</span>
          <CustomSelect value={sessionId} ariaLabel="收件会话" disabled={sending || !options.length}
            options={options.map(s => duplicates.has(s.label) ? { ...s, label: `${s.label} · ${s.value.slice(0, 8)}` } : s)}
            placeholder={!projectId ? "请先选择项目" : sessions.error ? "会话读取失败" : !sessions.data ? "正在读取会话…" : options.length ? "选择会话" : "该项目暂无会话"}
            onChange={next => { setSessionId(next); setSendError(""); }} />
        </div>
      </div>}
      {source.error && <Notice>{source.error} <button type="button" className="btn small ghost" onClick={source.retry}>重试读取</button></Notice>}
      {sendError && <Notice>{sendError}</Notice>}
    </div>
    <DialogActions>
      <button type="button" className="btn ghost" disabled={sending} onClick={close}>取消</button>
      <button type="button" className="btn primary" disabled={disabled || sending || (mail ? !recipient : !tool)}
        onClick={mail ? send : onBackground}>{mail ? sending ? "发送中…" : "发送提取请求" : "开始后台提取"}</button>
    </DialogActions>
  </Modal>;
}
