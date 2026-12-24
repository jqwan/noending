import { useState } from "react";
import { api } from "../../api";
import { EVT_TERMINALS } from "../../app/routes";
import type { Session } from "../../types";
import { terminalForContinue } from "./continueDesktop";
import { TerminalMessageComposer } from "./TerminalMailbox";
import { useMailbox } from "./useMailbox";
import { useSessionTerminals } from "./useSessionTerminals";
import { useTerminalResumeStates } from "./useTerminalResumeStates";

function LiveComposer({ id, session, onSubmitted }: { id: string; session: string; onSubmitted?: (text: string) => void }) {
  const { notification, refresh, error } = useMailbox(id);
  const bound = notification?.terminal_id === id && notification.session_id === session;
  return <>
    {error && <p className="small warning" role="alert">{error}
      <button className="btn small" onClick={() => void refresh()}>重试</button>
    </p>}
    <TerminalMessageComposer history live terminalId={id} sessionId={session}
      notification={bound && !error ? notification : null} refresh={refresh} onSubmitted={onSubmitted} />
  </>;
}

export default function HistoryComposer({ session, onSubmitted }: { session: Session; onSubmitted?: (text: string) => void }) {
  const { id } = session;
  const { terminals, loading } = useSessionTerminals();
  const state = useTerminalResumeStates([id])[id];
  const [starting, setStarting] = useState(false);
  const selected = terminalForContinue(id, terminals.filter(t => t.session_id === id));
  if (session.archived_at) return null;
  if (selected?.live) return <LiveComposer key={selected.terminal_id} id={selected.terminal_id} session={id} onSubmitted={onSubmitted} />;
  if (!state?.available) return null;
  const sendStopped = async (body: string) => {
    setStarting(true);
    try {
      await api.historySendMessage(id, body);
      window.dispatchEvent(new CustomEvent(EVT_TERMINALS));
    } finally { setStarting(false); }
  };
  return <>
    <div className="chat-activity small muted" role="status">
      {starting ? "正在接续并发送…" : "发送时自动接续原会话"}
    </div>
    <TerminalMessageComposer history live={false} terminalId="" sessionId={id}
      notification={null} refresh={async () => {}} sendStopped={sendStopped}
      cacheImage={image => api.chatCacheImage(id, image)}
      stoppedReady={!loading} onSubmitted={onSubmitted} />
  </>;
}
