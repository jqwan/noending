import { useState, type ComponentProps } from "react";
import { api } from "../../api";
import { EVT_TERMINALS } from "../../app/routes";
import type { Session, AgentRuntimeOverrides } from "../../types";
import { useAgentRuntime } from "../agent-tools/useAgentRuntime";
import { ChatActivity } from "./ChatActivity";
import RuntimePopover from "./RuntimePopover";
import { terminalForContinue } from "./continueDesktop";
import { TerminalMessageComposer } from "./TerminalMailbox";
import { useMailbox } from "./useMailbox";
import { useSessionTerminals } from "./useSessionTerminals";
import { useTerminalResumeStates } from "./useTerminalResumeStates";

function LiveComposer({ id, session, onSubmitted, activity, mailbox }: {
  mailbox?: ReturnType<typeof useMailbox>;
  id: string; session: Session; onSubmitted?: (text: string) => void; activity?: ComponentProps<typeof ChatActivity>;
}) {
  const shared = mailbox?.terminalId === id ? mailbox : undefined;
  const local = useMailbox(shared ? undefined : id);
  const { notification, refresh, error } = shared ?? local;
  const bound = notification?.terminal_id === id && notification.session_id === session.id;
  return <>
    {error && <p className="small warning" role="alert">{error}
      <button className="btn small" onClick={() => void refresh()}>重试</button>
    </p>}
    <TerminalMessageComposer history live terminalId={id} sessionId={session.id} commands={session}
      context={activity && <ChatActivity {...activity} waiting={bound && notification.waiting} notification={bound && !error ? notification : null} />}
      notification={bound && !error ? notification : null} refresh={refresh} onSubmitted={onSubmitted} />
  </>;
}

type Props = {
  mailbox?: ReturnType<typeof useMailbox>;
  session: Session;
  activity?: ComponentProps<typeof ChatActivity>;
  onSubmitted?: (text: string) => void;
  choice?: AgentRuntimeOverrides;
  onChoose: (value: AgentRuntimeOverrides) => void;
};

function ResumeModel({ session, choice, onChoose, disabled }: Props & { disabled: boolean }) {
  const runtime = useAgentRuntime(session.agent);
  return <RuntimePopover floating agent={session.agent} runtime={runtime} disabled={disabled}
    value={choice ?? runtime.settings?.overrides ?? { model: null, provider: null, effort: null }}
    onChange={onChoose} />;
}

export default function HistoryComposer({ mailbox, session, onSubmitted, choice, onChoose, activity }: Props) {
  const { id } = session;
  const { terminals, loading } = useSessionTerminals();
  const state = useTerminalResumeStates([id])[id];
  const [starting, setStarting] = useState(false);
  const selected = terminalForContinue(id, terminals.filter(t => t.session_id === id));
  if (session.archived_at) return null;
  if (selected?.live) return <LiveComposer mailbox={mailbox} activity={activity} key={selected.terminal_id} id={selected.terminal_id} session={session} onSubmitted={onSubmitted} />;
  if (!state?.available) return null;
  const sendStopped = async (body: string) => {
    setStarting(true);
    try {
      if (choice) await api.historySendMessage(id, body, choice);
      else await api.historySendMessage(id, body);
      window.dispatchEvent(new CustomEvent(EVT_TERMINALS));
    } finally { setStarting(false); }
  };
  const model = <div className="chat-activity chat-resume small muted">
    <ResumeModel session={session} choice={choice} onChoose={onChoose} disabled={starting || loading} />
    {(starting || choice) && <span role="status" aria-busy={starting || undefined} className="truncate">
      {starting ? "正在接续并发送…" : "仅本次续接"}
    </span>}
  </div>;
  return <TerminalMessageComposer context={model} history live={false} terminalId="" sessionId={id} commands={session}
    notification={null} refresh={async () => {}} sendStopped={sendStopped}
    cacheImage={image => api.chatCacheImage(id, image)}
    stoppedReady={!loading} onSubmitted={onSubmitted} />;
}
