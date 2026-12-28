import { RemoteMailboxWriteButton } from "../sessions/MailboxCompose";
import { useLayoutEffect, useState, type ReactNode } from "react";
import MessageBar from "../sessions/MessageBar";
import { emptyMessage, messageBody, type MessageDraft } from "../sessions/messageDraft";
import { useRead } from "../../mobile/hooks";
import type { useIntent } from "../../mobile/intent";
import type { MobileApi } from "../../mobile/contracts";
import type { AgentTool, MailboxMessage, TerminalMessageDelivery } from "../../types";
import { MailboxList } from "../sessions/MailboxMessages";
import type { Destination } from "./clients";
import type { LinkedSource } from "./linked";

type Props = { id: string; source: LinkedSource; intents: ReturnType<typeof useIntent>; disabled: boolean };

function useDraft({ source, id, intents, disabled }: Props) {
  const { drafts, sent } = source.memory;
  const key = "message:" + id;
  // Keep the wire body under the shared key so the existing receipt handler
  // can still reconcile and clear it while the editor is unmounted.
  const partsKey = "messageParts:" + id;
  const [value, update] = useState<MessageDraft>(() => {
    const text = drafts.get(key) ?? "";
    const parts = drafts.get(partsKey);
    if (parts && text) {
      const { text: content, quotes } = JSON.parse(parts);
      const saved = { ...emptyMessage, text: content, quotes };
      if (messageBody(saved) === text) return saved;
    }
    return { ...emptyMessage, text };
  });
  const completed = intents.completed;
  const body = messageBody(value);
  useLayoutEffect(() => {
    if (completed?.target === id && completed.action === "message" && body === sent.get(key)) change(emptyMessage);
  }, [completed]);
  const locked = disabled || !!intents.record;
  function change({ text, quotes }: MessageDraft) {
    const next = { ...emptyMessage, text, quotes };
    const body = messageBody(next);
    if (body) drafts.set(key, body); else drafts.delete(key);
    if (quotes.length) drafts.set(partsKey, JSON.stringify({ text, quotes })); else drafts.delete(partsKey);
    update(next);
  }
  function send(delivery: TerminalMessageDelivery) {
    if (!locked && intents.start(id, "message", body, delivery, true)) sent.set(key, body);
  }
  return { value, change, send, locked };
}

export function LinkedComposer(props: Props & { activity?: ReactNode }) {
  const { value, change, send, locked } = useDraft(props);
  const modes = props.source.memory.drafts;
  const key = "delivery:" + props.id;
  const [delivery, setDelivery] = useState<TerminalMessageDelivery>(() => modes.get(key) === "steer" ? "steer" : "queue");
  return <MessageBar context={props.activity} label="消息内容" value={value} change={change} delivery={delivery}
    setDelivery={value => { modes.set(key, value); setDelivery(value); }}
    send={() => send(delivery)} disableMode={props.disabled} disableSend={locked}
    manualInput />;
}

export function LinkedMailbox(props: Props & {
  api: MobileApi; epoch: number; onError: (error: unknown) => void; online: boolean;
  open: (target: Destination) => void;
}) {
  const { epoch, onError, id, online, api, source, open } = props;
  const [depth, setDepth] = useState(1);
  const { data, error } = useRead(async () => {
    const items = new Map<string, MailboxMessage>();
    let page = await api.mailbox(id);
    const total = page.total, unread = page.unread;
    for (let n = 1; ; n++) {
      for (const letter of page.items) {
        const sender = source.sessions.find(s => s.id === letter.sender_session_id);
        items.set(letter.id, { ...letter, recipient_session_id: id,
          sender: sender ? { title: sender.title, agent: sender.agent as AgentTool } : undefined });
      }
      if (n >= depth || page.next_cursor == null) break;
      page = await api.mailbox(id, page.next_cursor);
    }
    return { items: [...items.values()], total: total ?? items.size, unread, next_cursor: page.next_cursor, depth };
  }, epoch + depth, onError);
  return <>
    <MailboxList linked sessionId={id} page={data} error={error} disabled={!online || data?.depth !== depth}
      more={() => setDepth(n => n + 1)} navigate={route => {
        if (route.view === "session") open({ kind: "session", id: route.sessionId, title: route.initialTitle });
      }} actions={<RemoteMailboxWriteButton sessionId={id} disabled={props.disabled} intents={props.intents} drafts={source.memory.drafts} sent={source.memory.sent} />} />
  </>;
}
