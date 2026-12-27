import { useEffect, useState } from "react";
import { api } from "../../api";
import type { TerminalSummary } from "../../types";
import TerminalActivityIndicator from "./TerminalActivityIndicator";
import { terminalActivityLabel } from "./terminalActivity";

type State = NonNullable<TerminalSummary["activity"]>["state"];

// Hooks announce lifecycle changes, but an agent may append several replies
// without changing state. Only the visible, running conversation needs a tick.
export function useChatSync(sessionId: string, state?: State) {
  useEffect(() => {
    if (!state || !["working", "completed", "failed", "interrupted", "waiting"].includes(state)) return;
    let timer: number | undefined;
    let stopped = false;
    const schedule = (delay: number) => {
      window.clearTimeout(timer);
      if (stopped || document.hidden) return;
      timer = window.setTimeout(async () => {
        try { await api.refreshSession(sessionId, true); }
        catch (error) { console.error(error); }
        if (state === "working") schedule(2200);
      }, delay);
    };
    // Give the native history writer time to flush after its final hook.
    const changed = () => schedule(450);
    changed();
    document.addEventListener("visibilitychange", changed);
    return () => {
      stopped = true;
      window.clearTimeout(timer);
      document.removeEventListener("visibilitychange", changed);
    };
  }, [sessionId, state]);
}

function Elapsed({ since }: { since: string | null }) {
  const [start] = useState(Date.now);
  const [now, setNow] = useState(Date.now);
  useEffect(() => {
    const timer = window.setInterval(() => setNow(Date.now()), 1000);
    return () => window.clearInterval(timer);
  }, []);
  const origin = since ? Date.parse(since) : start;
  const seconds = Math.max(0, Math.floor((now - origin) / 1000));
  const minutes = Math.floor(seconds / 60);
  const elapsed = minutes >= 60 ? `${Math.floor(minutes / 60)} 小时 ${minutes % 60} 分`
    : minutes ? `${minutes} 分 ${seconds % 60} 秒` : `${seconds} 秒`;
  return <span className="chat-elapsed" aria-hidden="true">{elapsed}</span>;
}

export function ChatActivity({ terminal, since, open, waiting }: {
  waiting?: boolean;
  terminal: TerminalSummary;
  since: string | null;
  open: () => void;
}) {
  const state = waiting ? "waiting" : terminal.activity?.state;
  if (!terminal.live || state === "idle" || state === "completed") return null;
  const label = state === "working" ? "正在处理" : state === "waiting" ? "等待确认"
    : !state || state === "unknown" ? "终端已连接，状态未知" : terminalActivityLabel(terminal);
  const current = since && Date.parse(since) >= Date.parse(terminal.created_at) ? since : null;
  return <div className="chat-activity small muted">
    <span aria-hidden="true"><TerminalActivityIndicator terminal={terminal} /></span>
    <span role="status">{label}</span>
    {state === "working" && <Elapsed since={current} />}
    <button type="button" className="btn small ghost" onClick={open}>{state === "waiting" ? "前往终端" : "查看终端"}</button>
  </div>;
}
