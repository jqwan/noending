import type { ClipboardEventHandler, RefObject } from "react";
import { submitMessageOnEnter } from "../../components/common";
import TerminalMessageActions from "../../components/TerminalMessageActions";
import type { TerminalMessageDelivery } from "../../types";

export type ResumeAction = { start: () => void; busy: boolean };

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
  resume?: ResumeAction;
  inputRef?: RefObject<HTMLTextAreaElement>;
  onPaste?: ClipboardEventHandler<HTMLTextAreaElement>;
  error?: string;
  manualInput?: boolean;
};

// Only an explicit click can resume a stopped session. Keep the draft until a
// separate, confirmed send, including when the user switches pages mid-resume.
export default function MessageBar(props: Props) {
  const { text, resume, disabled, error } = props;
  const oversize = new TextEncoder().encode(text).length > 16384;
  const blocked = props.disableSend || disabled || oversize || !text.trim();
  return <div className="terminal-message-bar">
    <form className="terminal-message-composer" onSubmit={e => {
      e.preventDefault();
      if (!resume && !blocked) props.send();
    }}>
      <textarea ref={props.inputRef} aria-label={props.label} value={text} disabled={disabled} rows={1}
        onPaste={props.onPaste} onChange={e => props.change(e.target.value)}
        placeholder={resume ? "先写草稿，接续后发送…" : "给终端发消息…"}
        aria-description={resume ? "接续会话后即可发送草稿" : "Enter 发送，Shift+Enter 换行"}
        onKeyDown={resume ? undefined : submitMessageOnEnter} />
      {resume ? <button type="button" className="btn small" disabled={resume.busy} onClick={resume.start}>
        {resume.busy ? "接续中…" : "接续会话"}
      </button> : <TerminalMessageActions delivery={props.delivery} onDeliveryChange={props.setDelivery}
        disableMode={props.disableMode} disableSend={blocked} desktop manualInput={props.manualInput} />}
      {(oversize || error) && <p className="small warning" role="alert">{oversize ? "消息不得超过 16 KiB。" : error}</p>}
    </form>
  </div>;
}
