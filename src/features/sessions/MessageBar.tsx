import type { ClipboardEventHandler, RefObject } from "react";
import { submitMessageOnEnter } from "../../components/common";
import TerminalMessageActions from "../../components/TerminalMessageActions";
import type { TerminalMessageDelivery } from "../../types";

type Props = {
  label: string;
  text: string;
  change: (value: string) => void;
  delivery: TerminalMessageDelivery;
  setDelivery: (value: TerminalMessageDelivery) => void;
  send: () => void;
  disableSend: boolean;
  disableMode: boolean;
  disabled?: boolean;
  inputRef?: RefObject<HTMLTextAreaElement>;
  onPaste?: ClipboardEventHandler<HTMLTextAreaElement>;
  error?: string;
  manualInput?: boolean;
};

export default function MessageBar(props: Props) {
  const { text, disabled, error } = props;
  const oversize = new TextEncoder().encode(text).length > 16384;
  const blocked = props.disableSend || disabled || oversize || !text.trim();
  return <div className="terminal-message-bar">
    <form className="terminal-message-composer" onSubmit={e => {
      e.preventDefault();
      if (!blocked) props.send();
    }}>
      <textarea ref={props.inputRef} aria-label={props.label} value={text} disabled={disabled} rows={1}
        onPaste={props.onPaste} onChange={e => props.change(e.target.value)}
        placeholder="发送消息…" aria-description="Enter 发送，Shift+Enter 换行"
        onKeyDown={submitMessageOnEnter} />
      <TerminalMessageActions delivery={props.delivery} onDeliveryChange={props.setDelivery}
        disableMode={props.disableMode} disableSend={blocked} desktop manualInput={props.manualInput} />
      {(oversize || error) && <p className="small warning" role="alert">{oversize ? "消息不得超过 16 KiB。" : error}</p>}
    </form>
  </div>;
}
