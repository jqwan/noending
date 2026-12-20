import { useLayoutEffect, useState } from "react";
import { Modal, submitMessageOnEnter } from "../../components/common";
import Notice from "../../components/Notice";
import Icon from "../../components/Icon";
import TerminalMessageActions from "../../components/TerminalMessageActions";
import { useRead } from "../../mobile/hooks";
import type { useIntent } from "../../mobile/intent";
import type { MobileApi } from "../../mobile/contracts";
import type { AgentTool, MailboxMessage, TerminalMessageDelivery } from "../../types";
import { MailboxList } from "../sessions/MailboxMessages";
import type { Destination } from "./clients";
import type { LinkedSource } from "./linked";

type Props = { id: string; source: LinkedSource; intents: ReturnType<typeof useIntent>; disabled: boolean };

function useDraft({ source, id, intents, disabled }: Props, kind: "send" | "message") {
  const { drafts, sent } = source.memory;
  const key = (kind === "send" ? "mail:" : "message:") + id;
  const [text, update] = useState(() => drafts.get(key) ?? "");
  const completed = intents.completed;
  useLayoutEffect(() => {
    if (completed?.target === id && completed.action === kind && text === sent.get(key)) update("");
  }, [completed]);
  const oversize = new TextEncoder().encode(text).length > 16384;
  const locked = disabled || !!intents.record || !text.trim() || oversize;
  function change(value: string) {
    if (value) drafts.set(key, value); else drafts.delete(key);
    update(value);
  }
  function send(delivery?: TerminalMessageDelivery) {
    if (locked || !intents.start(id, kind, text, delivery)) return false;
    sent.set(key, text);
    return true;
  }
  return { text, change, send, oversize, locked };
}

export function LinkedComposer(props: Props) {
  const { text, change, send, oversize, locked } = useDraft(props, "message");
  const [delivery, setDelivery] = useState<TerminalMessageDelivery>("queue");
  return <div className="terminal-message-bar">
    <form className="terminal-message-composer" onSubmit={e => { e.preventDefault(); send(delivery); }}>
      <textarea aria-label="消息内容" rows={1} value={text} onChange={e => change(e.target.value)}
        placeholder="给终端发消息…" aria-description="Enter 发送，Shift+Enter 换行" onKeyDown={submitMessageOnEnter} />
      <TerminalMessageActions delivery={delivery} onDeliveryChange={setDelivery}
        disableMode={props.disabled} disableSend={locked} desktop manualInput />
      {oversize && <p className="small warning" role="alert">消息不得超过 16 KiB。</p>}
    </form>
  </div>;
}

export function LinkedMailbox(props: Props & {
  api: MobileApi; epoch: number; onError: (error: unknown) => void; online: boolean;
  open: (target: Destination) => void;
}) {
  const { epoch, onError, id, online, api, source, open, disabled, intents } = props;
  const [depth, setDepth] = useState(1);
  const [writing, setWriting] = useState(false);
  const { text, change, send, oversize, locked } = useDraft(props, "send");
  const { data, error } = useRead(async () => {
    const items = new Map<string, MailboxMessage>();
    let page = await api.mailbox(id);
    const total = page.total, unread = page.unread;
    for (let n = 1; ; n++) {
      for (const letter of page.items) {
        const sender = source.sessions.find(s => s.id === letter.sender_session_id);
        items.set(letter.id, { ...letter, recipient_session_id: id,
          sender: sender && { title: sender.title, agent: sender.agent as AgentTool } });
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
      }} actions={<button type="button" className="btn small ghost icon-button" title="写信" aria-label="写信"
        disabled={disabled || !!intents.record} onClick={() => setWriting(true)}><Icon name="chatPlus" /></button>} />
    {writing && <Modal title="写信" onClose={() => setWriting(false)}>
      <form className="mailbox-compose mailbox-history-compose" onSubmit={e => {
        e.preventDefault();
        if (send()) setWriting(false);
      }}>
        <textarea data-dialog-autofocus aria-label="信件正文" value={text} onChange={e => change(e.target.value)}
          placeholder="写给本次对话" onKeyDown={submitMessageOnEnter} />
        {oversize && <Notice>来信不得超过 16 KiB。</Notice>}
        {!online && <Notice tone="warning">暂时无法连接电脑</Notice>}
        <div className="mailbox-compose-actions"><button className="btn primary" type="submit" disabled={locked}>发信</button></div>
      </form>
    </Modal>}
  </>;
}
