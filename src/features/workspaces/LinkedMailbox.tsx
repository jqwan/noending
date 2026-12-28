import { RemoteMailboxWriteButton } from "../sessions/MailboxCompose";
import { useLayoutEffect, useState } from "react";
import MessageBar from "../sessions/MessageBar";
import { useRemoteMailbox } from "../../mobile/useRemoteMailbox";
import type { useIntent } from "../../mobile/intent";
import type { MobileApi } from "../../mobile/contracts";
import type { AgentTool, TerminalMessageDelivery } from "../../types";
import { MailboxList } from "../sessions/MailboxMessages";
import type { Destination } from "./clients";
import type { LinkedSource } from "./linked";

type Props = { id: string; source: LinkedSource; intents: ReturnType<typeof useIntent>; disabled: boolean };

function useDraft({ source, id, intents, disabled }: Props) {
  const { drafts, sent } = source.memory;
  const key = "message:" + id;
  const [text, update] = useState(() => drafts.get(key) ?? "");
  const completed = intents.completed;
  useLayoutEffect(() => {
    if (completed?.target === id && completed.action === "message" && text === sent.get(key)) update("");
  }, [completed]);
  const oversize = new TextEncoder().encode(text).length > 16384;
  const locked = disabled || !!intents.record || !text.trim() || oversize;
  function change(value: string) {
    if (value) drafts.set(key, value); else drafts.delete(key);
    update(value);
  }
  function send(delivery?: TerminalMessageDelivery) {
    if (locked || !intents.start(id, "message", text, delivery, true)) return false;
    sent.set(key, text);
    return true;
  }
  return { text, change, send, oversize, locked };
}

export function LinkedComposer(props: Props) {
  const { text, change, send, locked } = useDraft(props);
  const modes = props.source.memory.drafts;
  const key = "delivery:" + props.id;
  const [delivery, setDelivery] = useState<TerminalMessageDelivery>(() => modes.get(key) === "steer" ? "steer" : "queue");
  return <MessageBar label="消息内容" text={text} change={change} delivery={delivery}
    setDelivery={value => { modes.set(key, value); setDelivery(value); }}
    send={() => send(delivery)} disableMode={props.disabled} disableSend={locked}
    manualInput />;
}

export function LinkedMailbox(props: Props & {
  api: MobileApi; epoch: number; onError: (error: unknown) => void; online: boolean;
  open: (target: Destination) => void;
}) {
  const { epoch, onError, id, online, api, source, open } = props;
  const { page, filter, setFilter, error, loading, more } = useRemoteMailbox(api, id, epoch, onError);
  const items = page?.items.map(letter => {
    const sender = source.sessions.find(s => s.id === letter.sender_session_id);
    return { ...letter, recipient_session_id: id,
      sender: sender ? { title: sender.title, agent: sender.agent as AgentTool } : undefined };
  });
  return <>
    <MailboxList linked sessionId={id} page={page && { ...page, items: items ?? [] }} error={error}
      disabled={!online || loading} filter={filter} setFilter={setFilter} more={more} navigate={route => {
        if (route.view === "session") open({ kind: "session", id: route.sessionId, title: route.initialTitle });
      }} actions={<RemoteMailboxWriteButton sessionId={id} disabled={props.disabled} intents={props.intents} drafts={source.memory.drafts} sent={source.memory.sent} />} />
  </>;
}
