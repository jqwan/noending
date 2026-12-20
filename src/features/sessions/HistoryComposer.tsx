import { useState } from "react";
import type { Session } from "../../types";
import { openSessionTerminal, terminalForContinue } from "./continueDesktop";
import { TerminalMessageComposer } from "./TerminalMailbox";
import { useMailbox } from "./useMailbox";
import { useSessionTerminals } from "./useSessionTerminals";
import { useTerminalResumeStates } from "./useTerminalResumeStates";

function LiveComposer({ id, session }: { id: string; session: string }) {
  const { notification, refresh, error } = useMailbox(id);
  const bound = notification?.terminal_id === id && notification.session_id === session;
  return <>
    {error && <p className="small warning" role="alert">{error}
      <button className="btn small" onClick={() => void refresh()}>重试</button>
    </p>}
    <TerminalMessageComposer history live terminalId={id} sessionId={session}
      notification={bound && !error ? notification : null} refresh={refresh} />
  </>;
}

export default function HistoryComposer({ session }: { session: Session }) {
  const { id } = session;
  const { terminals, loading } = useSessionTerminals();
  const state = useTerminalResumeStates([id])[id];
  const [busy, setBusy] = useState(false);
  const selected = terminalForContinue(id, terminals.filter(t => t.session_id === id));
  if (session.archived_at) return null;
  if (selected?.live) return <LiveComposer key={selected.terminal_id} id={selected.terminal_id} session={id} />;
  if (!state?.available) return null;
  const start = async () => {
    if (busy || loading) return;
    setBusy(true);
    // Resume through the usual workspace checks, without navigating away from history.
    try { await openSessionTerminal(session, () => {}); }
    finally { setBusy(false); }
  };
  return <TerminalMessageComposer history live={false} terminalId="" sessionId={id}
    notification={null} refresh={async () => {}} resume={{ start, busy: loading || busy }} />;
}
