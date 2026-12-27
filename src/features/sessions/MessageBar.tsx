import { useImperativeHandle, useLayoutEffect, useRef, type ClipboardEventHandler, type ReactNode, type RefObject } from "react";
import { open } from "@tauri-apps/plugin-dialog";
import Icon from "../../components/Icon";
import { submitMessageOnEnter } from "../../components/common";
import { showToast } from "../../components/Toast";
import TerminalMessageActions from "../../components/TerminalMessageActions";
import type { TerminalMessageDelivery } from "../../types";
import { appendDraft, MESSAGE_LIMIT, messageBytes, useChatDraft } from "./ChatDraft";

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
  busy?: boolean;
  hideMode?: boolean;
  context?: ReactNode;
  inputRef?: RefObject<HTMLTextAreaElement>;
  onPaste?: ClipboardEventHandler<HTMLTextAreaElement>;
  error?: string;
  manualInput?: boolean;
  allowFilePaths?: boolean;
};

export default function MessageBar(props: Props) {
  const { text, disabled, busy, error } = props;
  const bytes = messageBytes(text);
  const oversize = bytes > MESSAGE_LIMIT;
  const blocked = props.disableSend || disabled || busy || oversize || !text.trim();
  const draft = useChatDraft();
  const ownInput = useRef<HTMLTextAreaElement>(null);
  const input = props.inputRef ?? ownInput;
  const inserting = useRef(false);

  // React replaces the stopped editor when a terminal binds. Record focus
  // before this DOM node leaves, and restore only inside the same conversation.
  useLayoutEffect(() => {
    const el = input.current;
    return () => { if (draft) draft.restoreFocus = document.activeElement === el; };
  }, [draft, input]);
  useLayoutEffect(() => {
    if (!draft?.restoreFocus || !input.current || disabled || busy) return;
    draft.restoreFocus = false;
    if (document.activeElement === document.body) input.current.focus({ preventScroll: true });
  }, [draft, input, disabled, busy]);

  useImperativeHandle(draft?.editor ?? null, () => ({
    insert(value, quote) {
      if (disabled || busy || !input.current) return showToast("输入框暂不可用，请稍后再试");
      const next = appendDraft(text, value, quote);
      if (next === null) return;
      inserting.current = true;
      props.change(next);
    },
  }));

  useLayoutEffect(() => {
    const el = input.current;
    if (!el) return;
    // Older WebViews do not implement field-sizing: content.
    if (typeof CSS !== "undefined" && !CSS.supports?.("field-sizing", "content")) {
      el.style.height = "auto";
      el.style.height = el.scrollHeight + "px";
    }
    if (inserting.current) {
      inserting.current = false;
      el.focus({ preventScroll: true });
      el.setSelectionRange(text.length, text.length);
      el.scrollTop = el.scrollHeight;
    }
  }, [text, input]);

  return <div className="terminal-message-bar">
    <form className="terminal-message-composer" aria-busy={busy || undefined}
      onMouseDown={e => {
        if (!draft || e.button !== 0 || !(e.target instanceof Element) ||
            !e.target.matches("form, .chat-tools, .terminal-message-actions")) return;
        e.preventDefault();
        input.current?.focus({ preventScroll: true });
      }}
      onSubmit={e => {
        e.preventDefault();
        if (!blocked) {
          input.current?.focus({ preventScroll: true });
          props.send();
        }
      }}>
      <textarea ref={input} aria-label={props.label} value={text} disabled={disabled} readOnly={busy} rows={1}
        onPaste={props.onPaste} onChange={e => props.change(e.target.value)}
        placeholder="发送消息…" aria-description="Enter 发送，Shift+Enter 换行"
        onKeyDown={submitMessageOnEnter} />
      {draft && <div className="chat-tools">
        {props.allowFilePaths && <button type="button" className="btn ghost icon-button"
          aria-label="插入文件路径" title="插入文件路径" disabled={disabled || busy}
          onClick={async () => {
            try {
              const paths = await open({ title: "插入文件路径", multiple: true, directory: false });
              // Use the current draft, or ignore a result from a closed session.
              if (paths?.length) draft.editor.current?.insert(paths.join("\n"), false);
            } catch (error) { showToast(String(error)); }
          }}><Icon name="paperclip" /></button>}
        {props.context}
      </div>}
      {!draft && props.context}
      <TerminalMessageActions delivery={props.delivery} onDeliveryChange={props.setDelivery}
        hideMode={props.hideMode} disableMode={props.disableMode} disableSend={blocked} desktop manualInput={props.manualInput} />
      {bytes >= MESSAGE_LIMIT * .9 && !oversize &&
        <span className="small muted message-limit">还可输入 {MESSAGE_LIMIT - bytes} 字节</span>}
      {(oversize || error) && <p className="small warning" role="alert">{oversize ? "消息不得超过 16 KiB。" : error}</p>}
    </form>
  </div>;
}
