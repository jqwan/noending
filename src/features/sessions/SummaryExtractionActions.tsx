import { useEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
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

const summaryNames = { project: "项目摘要", session: "会话摘要", task: "协作摘要" };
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
  const mail = method === "mail";
  const settings = useDialogRead("settings", api.getExtractionSettings);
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
  const tool = settings.data?.tool;
  const close = () => { if (!pending.current) onClose(); };
  const send = async () => {
    if (pending.current || disabled || !recipient) return;
    pending.current = true;
    setSending(true);
    setSendError("");
    try {
      await api.mailboxSend(recipient.value, [
        `请${action} NoEnding 中的${summaryNames[kind]}（目标类型 ${kind}，目标 ID ${id}，模式 ${mode}）。`,
        "请在本会话按 NoEnding Skill 的「整理摘要」指引读取目标材料，自行提取并提交结果，核对保存回执。",
      ].join("\n"));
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
    <div className="summary-extraction-fields">
      <div className="summary-extraction-methods" role="radiogroup" aria-label="提取方式">
        <label><input type="radio" name="summary-method" checked={!mail} disabled={sending}
          onChange={() => { setMethod("background"); setSendError(""); }} />后台提取</label>
        <label><input type="radio" name="summary-method" checked={mail} disabled={sending}
          onChange={() => setMethod("mail")} />发信给会话</label>
      </div>
      {mail ? <>
        <div className="summary-extraction-field"><span className="label">收件项目</span>
          <CustomSelect value={projectId} ariaLabel="收件项目" options={projectOptions}
            disabled={sending || !projectOptions.length} placeholder={projects.data ? projectOptions.length ? "选择项目" : "暂无可选项目" : projects.error ? "项目读取失败" : "正在读取项目…"}
            onChange={next => { setProjectId(next); setSessionId(""); setSendError(""); }} />
        </div>
        <div className="summary-extraction-field"><span className="label">收件会话</span>
          <CustomSelect value={sessionId} ariaLabel="收件会话" disabled={sending || !options.length}
            options={options.map(s => duplicates.has(s.label) ? { ...s, label: `${s.label} · ${s.value.slice(0, 8)}` } : s)}
            placeholder={!projectId ? "请先选择项目" : sessions.error ? "会话读取失败" : !sessions.data ? "正在读取会话…" : options.length ? "选择会话" : "该项目暂无会话"}
            onChange={next => { setSessionId(next); setSendError(""); }} />
        </div>
        <p className="muted small">请求将投递到会话信箱，等待对方查收并提交摘要。</p>
      </> : <p className="muted small">{tool === "none" ? "后台提取已停用。可在「设置 → 摘要」中选择运行工具。"
        : tool ? `使用 ${AGENT_TOOL_LABELS[tool]} 和已设置的模型与推理参数提取。` : settings.error ? null : "正在读取后台提取设置…"}</p>}
      {source.error && <Notice>{source.error} <button type="button" className="btn small ghost" onClick={source.retry}>重试读取</button></Notice>}
      {sendError && <Notice>{sendError}</Notice>}
    </div>
    <DialogActions>
      <button type="button" className="btn ghost" disabled={sending} onClick={close}>取消</button>
      <button type="button" className="btn primary" disabled={disabled || sending || (mail ? !recipient : !tool || tool === "none")}
        onClick={mail ? send : onBackground}>{mail ? sending ? "发送中…" : "发送提取请求" : "开始后台提取"}</button>
    </DialogActions>
  </Modal>;
}
