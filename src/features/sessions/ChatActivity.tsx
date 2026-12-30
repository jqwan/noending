import { useEffect, useRef, useState } from "react";
import Icon from "../../components/Icon";
import PopupMenu from "../../components/PopupMenu";
import { showToast } from "../../components/Toast";
import "./chatActivity.css";
import { api } from "../../api";
import { usePendingChatInput } from "./ChatQueue";
import ChatModel from "./ChatModel";
import type { TerminalNotifications, TerminalRuntime, TerminalSummary } from "../../types";
import TerminalActivityIndicator from "./TerminalActivityIndicator";
import { terminalActivityLabel } from "./terminalActivity";

type State = NonNullable<TerminalSummary["activity"]>["state"];

// Hooks announce lifecycle changes, but an agent may append several replies
// without changing state. Only the visible, running conversation needs a tick.
export function useChatSync(sessionId: string, state?: State, revision?: number) {
  useEffect(() => {
    if (!state || !["working", "completed", "failed", "interrupted", "waiting"].includes(state)) return;
    let timer: number | undefined;
    let stopped = false;
    const schedule = (delay: number) => {
      window.clearTimeout(timer);
      if (stopped || document.hidden) return;
      timer = window.setTimeout(async () => {
        let watching = false;
        try { watching = !!(await api.refreshSession(sessionId, true))?.watching; }
        catch (error) { console.error(error); }
        if (state === "working") schedule(watching ? 8500 : 2200);
      }, delay);
    };
    // Give the native history writer time to flush after its final hook.
    const changed = () => schedule(state === "working" ? 0 : 450);
    changed();
    document.addEventListener("visibilitychange", changed);
    return () => {
      stopped = true;
      window.clearTimeout(timer);
      document.removeEventListener("visibilitychange", changed);
    };
  }, [sessionId, state, revision]);
}

function Elapsed({ since }: { since: string | null }) {
  const [start] = useState(Date.now);
  const [now, setNow] = useState(Date.now);
  useEffect(() => {
    const timer = window.setInterval(() => setNow(Date.now()), 1000);
    return () => window.clearInterval(timer);
  }, []);
  const origin = since ? Date.parse(since) : start;
  const seconds = Math.max(0, Math.floor((now - (Number.isFinite(origin) ? origin : start)) / 1000));
  const minutes = Math.floor(seconds / 60);
  const elapsed = minutes >= 60 ? `${Math.floor(minutes / 60)} 小时 ${minutes % 60} 分`
    : minutes ? `${minutes} 分 ${seconds % 60} 秒` : `${seconds} 秒`;
  return <span className="chat-elapsed" aria-hidden="true">{elapsed}</span>;
}

function RuntimeInfo({ value, terminal, change }: { value?: TerminalRuntime; terminal: TerminalSummary; change?: () => void }) {
  const { agent, activity } = terminal;
  const selected = activity?.selection;
  const anchor = useRef<HTMLButtonElement>(null);
  const [open, setOpen] = useState(false);
  const model = selected?.model ?? value?.model;
  const provider = selected ? selected.provider : value?.provider;
  const different = selected && value?.model && (model !== value.model || (agent === "pi" && provider !== value.provider));
  const active = activity?.state === "working" || activity?.state === "waiting";
  const { context_tokens: used, context_window: capacity, effort, compacted } = different ? {} : value ?? {};
  const data = (n: number | undefined) => n?.toLocaleString("zh-CN");
  const percent = capacity && used != null ? Math.round(100 * used / capacity) : null;
  const amount = used != null ? (agent === "pi" ? "约 " : "") + data(used) +
    (capacity ? " / " + data(capacity) : "") + " tokens" : undefined;
  const status = [model, effort, amount, compacted && "已压缩上下文"].filter(Boolean).join(" · ");
  if (!status && !provider && !capacity) return null;
  return <>
    <button type="button" ref={anchor} className="btn ghost small chat-metrics" aria-expanded={open}
      title={status || "本轮运行信息"} aria-label="查看模型与上下文" onClick={() => setOpen(old => !old)}>
      {percent == null ? <Icon name="spark" /> : <svg className="chat-meter" aria-hidden="true" viewBox="0 0 20 20">
        <circle cx="10" cy="10" r="7.5" opacity=".25" />
        <circle cx="10" cy="10" r="7.5" pathLength="100" strokeDasharray={Math.min(100, percent) + " 100"} />
      </svg>}
      <span className="truncate chat-model">{model ?? provider}</span>
      {percent != null && <span className="chat-percent">{percent}%</span>}
    </button>
    {open && <PopupMenu anchorRef={anchor} placement="top" className="chat-metric-popup" role="dialog"
      aria-label="本轮运行信息" onDismiss={() => setOpen(false)}>
      <dl>
        {model && <><dt>{selected ? "当前选用" : "模型"}</dt><dd>{model}</dd></>}
        {provider && <><dt>服务商</dt><dd>{provider}</dd></>}
        {different && <><dt>{active ? "本轮模型" : "上轮模型"}</dt>
          <dd>{[value?.provider, value?.model].filter(Boolean).join(" / ")}</dd></>}
        {effort && <><dt>推理强度</dt><dd>{effort}</dd></>}
        {amount ? <><dt>{agent === "codex" ? "最近一次上下文" : agent === "claude_code" ? "最近一次输入（含缓存）" : "上下文"}</dt><dd>{amount}</dd></> :
          !!capacity && <><dt>上下文窗口</dt><dd>{data(capacity)} tokens</dd></>}
        {compacted && <><dt>本轮压缩</dt><dd>已压缩上下文</dd></>}
      </dl>
      {change && <button type="button" className="btn small ghost chat-change" onClick={() => {
        setOpen(false);
        change();
      }}>切换模型与推理设置 <Icon name="chevronRight" /></button>}
    </PopupMenu>}
  </>;
}

function StopTurn({ terminal, sessionId, revision }: { terminal: TerminalSummary; sessionId: string; revision: number }) {
  const [requested, setRequested] = useState(false);
  const clicked = useRef(false);
  const stop = async () => {
    if (clicked.current) return;
    clicked.current = true;
    setRequested(true);
    try {
      await api.terminalInterruptTurn(terminal.terminal_id, sessionId, terminal.identity_revision, revision);
    } catch (error) {
      // An uncertain result is not a license to interrupt the next turn.
      showToast("未能确认停止结果，请查看终端。" + String(error));
    }
  };
  return <button type="button" className="btn small ghost icon-button chat-stop" title="停止本轮，保留终端"
    disabled={requested} onClick={() => void stop()} aria-label={requested ? "已请求停止" : "停止本轮"}>
    <Icon name="stop" />
  </button>;
}

export function ChatActivity({ terminal, since, open, waiting, notification }: {
  notification?: TerminalNotifications | null;
  waiting?: boolean;
  terminal: TerminalSummary;
  since: string | null;
  open: () => void;
}) {
  const activity = terminal.activity;
  const state = waiting ? "waiting" : activity?.state;
  const idle = state === "idle" || state === "completed";
  const progress = state === "working" ? activity?.progress : undefined;
  const runtime = activity?.runtime;
  const pending = usePendingChatInput();
  const [changing, setChanging] = useState(false);
  const guard = idle && activity && !pending && terminal.session_id && notification?.managed &&
    terminal.terminal_id === notification.terminal_id && terminal.session_id === notification.session_id &&
    terminal.identity_revision === notification.identity_revision && !notification.writing &&
    !notification.waiting && notification.draft_revision == null && !notification.error &&
    ["codex", "pi", "claude_code", "antigravity"].includes(terminal.agent)
    ? { identity_revision: terminal.identity_revision, activity_revision: activity.revision, input_revision: notification.input_revision }
    : undefined;
  if (!terminal.live || (idle && !runtime && !activity?.selection && !guard && !changing)) return null;
  const label = state === "working" ? progress?.label || "正在处理" : state === "waiting" ? "等待确认"
    : !state || state === "unknown" ? "终端已连接，状态未知" : terminalActivityLabel(terminal);
  const current = since && Date.parse(since) >= Date.parse(terminal.created_at) ? since : null;
  const stop = state === "working" && activity?.can_interrupt && terminal.session_id;
  return <div className="chat-activity chat-native small muted" data-busy={!idle || undefined}>
    {runtime || activity?.selection ? <RuntimeInfo value={runtime} terminal={terminal} change={guard ? () => setChanging(true) : undefined} />
      : guard && <button type="button" className="btn ghost small chat-model-switch" onClick={() => setChanging(true)}
        title="切换模型与推理设置"><Icon name="spark" />切换模型</button>}
    {changing && <ChatModel terminal={terminal} guard={guard} close={() => setChanging(false)} />}
    {!idle && <>
      <span aria-hidden="true"><TerminalActivityIndicator terminal={terminal} /></span>
      <span role="status" className="chat-stage truncate" title={[label, progress?.detail].filter(Boolean).join(" · ")}>
        {label}{progress?.detail && <span className="chat-step"> · {progress.detail}</span>}
      </span>
      {state === "working" && <Elapsed key={activity?.revision} since={current} />}
      {stop && <StopTurn key={[terminal.terminal_id, terminal.identity_revision, activity.revision].join("/")}
        terminal={terminal} sessionId={stop} revision={activity.revision} />}
      <button type="button" className="btn small ghost chat-open-terminal" onClick={open}
        aria-label={state === "waiting" ? "前往终端" : "查看终端"} title={state === "waiting" ? "在原终端完成确认" : "查看终端"}>
        <Icon name="terminal" /><span>{state === "waiting" ? "前往终端" : "查看终端"}</span>
      </button>
    </>}
  </div>;
}
