import { useImperativeHandle, useLayoutEffect, useRef, useState, type ReactNode, type RefObject } from "react";
import { submitMessageOnEnter } from "../../components/common";
import { showToast } from "../../components/Toast";
import TerminalMessageActions from "../../components/TerminalMessageActions";
import type { TerminalMessageDelivery } from "../../types";
import type { PanelReferences } from "../workbench/references";
import { useChatDraft } from "./ChatDraft";
import { AttachmentButton, DraftParts, useAttachmentInput } from "./ChatAttachments";
import { useChatCommands, type CommandScope } from "./ChatCommands";
import { fitsMessage, MESSAGE_LIMIT, messageBody, messageBytes, validPath, type MessageDraft } from "./messageDraft";
import "./chatComposer.css";

type Props = {
  label: string;
  value: MessageDraft;
  panel?: PanelReferences;
  change: (value: MessageDraft) => void;
  delivery: TerminalMessageDelivery;
  setDelivery: (value: TerminalMessageDelivery) => void;
  send: (body: string) => void;
  disableSend: boolean;
  disableMode: boolean;
  disabled?: boolean;
  busy?: boolean;
  hideMode?: boolean;
  context?: ReactNode;
  inputRef?: RefObject<HTMLTextAreaElement>;
  addImages?: (files: File[], start: number, end: number) => void;
  error?: string;
  manualInput?: boolean;
  allowFilePaths?: boolean;
  commands?: CommandScope;
};

function filesFrom(data: DataTransfer) {
  const files = Array.from(data.files ?? []);
  if (files.length) return files;
  return Array.from(data.items ?? []).flatMap(item => {
    const file = item.kind === "file" && item.getAsFile();
    return file ? [file] : [];
  });
}

export default function MessageBar(props: Props) {
  const { value, disabled, busy, error } = props;
  const { text, quotes, attachments } = value;
  const references = props.panel?.items;
  const body = messageBody(references?.length
    ? { ...value, quotes: [...quotes, ...references.map(item => item.text)] }
    : value);
  const bytes = messageBytes(body);
  const oversize = bytes > MESSAGE_LIMIT;
  const locked = !!disabled || !!busy;
  // Opening a panel alone must not turn an empty editor into a sendable draft.
  const hasContent = text.trim() || quotes.length || attachments.length || references?.some(ref => ref.selection);
  const blocked = props.disableSend || locked || oversize || !hasContent;
  const draft = useChatDraft();
  const chat = !!draft || !!props.allowFilePaths;
  const form = useRef<HTMLFormElement>(null);
  const ownInput = useRef<HTMLTextAreaElement>(null);
  const input = props.inputRef ?? ownInput;
  const caret = useRef<number>();
  const [expanded, setExpanded] = useState(false);
  const focus = () => input.current?.focus({ preventScroll: true });
  const commands = useChatCommands(input, locked ? undefined : props.commands, (start, end, insert) => {
    const next = { ...value, text: text.slice(0, start) + insert + text.slice(end) };
    if (fitsMessage(next)) {
      caret.current = start + insert.length;
      props.change(next);
    }
  });
  function change(next: MessageDraft) {
    commands.close();
    props.change(next);
    focus();
  }
  const { pick, dragging } = useAttachmentInput(form, props.allowFilePaths && !locked ? (paths, kind) => {
    if (!paths.every(validPath)) return showToast("请选择不含换行或控制字符的本机路径");
    const existing = new Set(attachments.map(item => item.path));
    const additions = [...new Set(paths)].filter(path => !existing.has(path)).map(path => ({ path, kind }));
    const next = { ...value, attachments: [...attachments, ...additions] };
    if (fitsMessage(next)) change(next);
  } : undefined);

  // React replaces the stopped editor when a terminal binds. Record focus
  // before this DOM node leaves, and restore only inside the same conversation.
  useLayoutEffect(() => {
    const el = input.current;
    return () => { if (draft) draft.restoreFocus = document.activeElement === el; };
  }, [draft, input]);
  useLayoutEffect(() => {
    if (!draft?.restoreFocus || !input.current || locked) return;
    draft.restoreFocus = false;
    if (document.activeElement === document.body) input.current.focus({ preventScroll: true });
  }, [draft, input, locked]);

  useImperativeHandle(draft?.editor ?? null, () => ({
    insert(content, quote) {
      if (locked || !input.current) return showToast("输入框暂不可用，请稍后再试");
      const separator = !text || text.endsWith("\n\n") ? "" : text.endsWith("\n") ? "\n" : "\n\n";
      const next = quote ? { ...value, quotes: [...quotes, content] } : { ...value, text: text + separator + content };
      if (!fitsMessage(next)) return;
      if (!quote) caret.current = next.text.length;
      change(next);
    },
  }));

  useLayoutEffect(() => {
    const el = input.current;
    if (!el) return;
    // Older WebViews do not implement field-sizing: content.
    if (typeof CSS !== "undefined" && !CSS.supports?.("field-sizing", "content")) {
      // Resolve the content height first, then clamp to the grid row. Clearing
      // the inline height lets the expanded state use its regular CSS height.
      el.style.height = expanded ? "" : "auto";
      if (!expanded) {
        const height = el.scrollHeight + "px";
        el.style.height = chat ? "min(" + height + ", 9lh, 23vh)" : height;
        if (chat) el.style.maxHeight = "100%";
      }
    }
    if (caret.current !== undefined) {
      el.focus({ preventScroll: true });
      el.setSelectionRange(caret.current, caret.current);
      if (caret.current === text.length) el.scrollTop = el.scrollHeight;
      caret.current = undefined;
    }
  }, [value, input, text, expanded, chat]);

  return <div className="terminal-message-bar" data-expanded={expanded || undefined}>
    <form ref={form} className="terminal-message-composer" aria-busy={busy || undefined}
      data-dragging={dragging || undefined}
      onDragOver={event => {
        if (chat && event.dataTransfer.types?.includes("Files")) {
          event.preventDefault();
          event.dataTransfer.dropEffect = props.allowFilePaths && !locked ? "copy" : "none";
        }
      }}
      onDrop={event => {
        if (!chat) return;
        const files = filesFrom(event.dataTransfer);
        const uri = event.dataTransfer.types?.includes("text/uri-list") && event.dataTransfer.getData("text/uri-list");
        if (!files.length && !event.dataTransfer.types?.includes("Files") && !(uri && /^file:/im.test(uri))) return;
        event.preventDefault();
        if (!props.allowFilePaths || locked || !files.length) return;
        if (files.every(file => file.type.startsWith("image/"))) props.addImages?.(files, 0, 0);
        else showToast("未能获取本机路径，请通过附件按钮选择文件或文件夹");
      }}
      onMouseDown={e => {
        if (!chat || e.button !== 0 || !(e.target instanceof Element) ||
            !e.target.matches("form, .chat-tools, .terminal-message-actions")) return;
        e.preventDefault();
        focus();
      }}
      onSubmit={e => {
        e.preventDefault();
        if (!blocked) {
          focus();
          commands.close();
          props.send(body);
        }
      }}>
      <DraftParts panel={props.panel} draft={value} change={change} disabled={locked} />
      <textarea ref={input} aria-label={props.label} value={text} disabled={disabled} readOnly={busy} rows={1}
        aria-controls={commands.controls} aria-activedescendant={commands.selected}
        aria-autocomplete={props.commands ? "list" : undefined}
        onPaste={event => {
          const items = filesFrom(event.clipboardData);
          const files = chat ? items : items.filter(file => file.type.startsWith("image/"));
          if (!files.length) return;
          event.preventDefault();
          if (!props.addImages) return showToast("互联会话不支持本机附件");
          if (locked) return;
          const el = event.currentTarget;
          props.addImages(files, el.selectionStart, el.selectionEnd);
        }}
        onChange={e => {
          props.change({ ...value, text: e.target.value });
          commands.search(e.target.value, e.target.selectionStart);
        }}
        onBlur={commands.close} onMouseDown={commands.close}
        placeholder="发送消息…"
        aria-description={commands.controls ? "上下选择，Enter 或 Tab 插入，Esc 取消" : "Enter 发送，Shift+Enter 换行"}
        onKeyDown={e => {
          commands.keyDown(e);
          if (e.key === "Escape" && !e.defaultPrevented && expanded && !e.nativeEvent.isComposing && e.nativeEvent.keyCode !== 229) {
            e.preventDefault();
            e.stopPropagation();
            setExpanded(false);
          }
          submitMessageOnEnter(e);
        }} />
      {commands.menu}
      {chat ? <div className="chat-tools">
        {props.allowFilePaths && <AttachmentButton pick={pick} disabled={locked} />}
        {props.context}
      </div> : props.context}
      <TerminalMessageActions delivery={props.delivery} onDeliveryChange={props.setDelivery}
        hideMode={props.hideMode} disableMode={props.disableMode} disableSend={blocked} desktop manualInput={props.manualInput}
        expanded={chat ? expanded : undefined}
        onExpand={() => { setExpanded(!expanded); focus(); }} />
      {bytes >= MESSAGE_LIMIT * .9 && !oversize && !error &&
        <span className="small muted message-limit">还可输入 {MESSAGE_LIMIT - bytes} 字节</span>}
      {(oversize || error) && <p className="small warning" role="alert" tabIndex={chat ? 0 : undefined}>{oversize ? "消息不得超过 16 KiB。" : error}</p>}
      {dragging && <div className="chat-drop-hint small">松开添加文件或文件夹路径</div>}
    </form>
  </div>;
}
