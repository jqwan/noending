import "./sessions.css";
import "./messageReveal.css";
import { useMessageReveal } from "./messageReveal";
import Icon from "../../components/Icon";
import DialogActions from "../../components/DialogActions";
import { useLayoutEffect, useMemo, useRef, useState } from "react";
import AgentToolIcon from "../../components/AgentToolIcon";
import { MessageCopy, MessageFileOpen, MessageMarkdown } from "./MessageMarkdown";
import { insertMessage, useChatDraft } from "./ChatDraft";
import { Modal, copyToClipboard } from "../../components/common";
import { showToast } from "../../components/Toast";
import { agentDisplayLabel, formatDateTime } from "./sessionDisplay";
import type { AgentTool, SessionMessage } from "../../types";

export { MD_COMPONENTS } from "./MessageMarkdown";

/** 一条会话消息：Conversation 只剩 user | assistant 两种 role 的 prose，
 *  `who` 由调用方给出（用户 / Codex / …）。 */
export interface SessionMessageData {
  sequence: number;
  role: "user" | "assistant";
  content: string;
  ts: string | null;
  who: string;
  agent?: AgentTool | null;
  /** 只用于模型回复：是否该轮的最终回复。 */
  turnFinal: boolean;
}

/** 消息的展示形状：谁说的由角色决定。 */
export function messageData(m: SessionMessage, agent: AgentTool | null): SessionMessageData {
  return {
    agent,
    sequence: m.sequence,
    role: m.role,
    content: m.content,
    ts: m.ts,
    who: m.role === "user" ? "用户" : agent === null ? "AgentTool" : agentDisplayLabel(agent),
    turnFinal: m.role === "assistant" ? m.turn_final : true,
  };
}

/**
 * 纯文本消息在列表里最多显示这么多字，全文点开弹窗看。Markdown 不走这里
 * （渲染结果不能按字数切，改用高度收口）。
 *
 * 不做就地「展开全文」：密排的一列里就地展开会把后面的消息越推越远，长内容
 * （代码、JSON、diff）在窄列里折行也很难读；弹窗给的是整块宽度 + 可滚动的一屏。
 */
const TRUNCATE_AT = 240;

/** 两种气泡：用户右、运行工具 左。 */
export default function SessionMessage({ msg, ordinal, highlighted, previousTs, animate = false, onReveal, chat = false }: {
  msg: SessionMessageData;
  /** 历史消息显示当前对话位置；sequence 仍用于滚动锚点。 */
  ordinal?: number;
  highlighted?: boolean;
  previousTs?: string | null;
  /** 由父层仅为本次新增的助手回复开启；历史不播放。 */
  animate?: boolean;
  /** 正文逐步展示并提交布局后，父层可按跟随状态滚动到底。 */
  onReveal?: () => void;
  /** 聊天展示完整正文，历史仍沿用原有摘要与全文弹窗。 */
  chat?: boolean;
}) {
  const editor = useChatDraft();
  const [open, setOpen] = useState(false);
  const [clamped, setClamped] = useState(false);
  const bodyRef = useRef<HTMLDivElement>(null);
  // 转录里的正文常带首尾空行（Codex 的尾部换行、pi 的一条前后各两个），
  // 而 `.event .body` 是 pre-wrap，不 trim 就会在上下渲染出空白行。
  const text = msg.content.trim();
  const readable = text !== "";
  const animated = animate && msg.role === "assistant";
  const { visible, revealing, finish } = useMessageReveal(text, `${msg.role}:${msg.sequence}`, animated, onReveal);
  const full = chat || animated;

  const user = msg.role === "user";
  const cls = user ? "is-user" : "is-agent";

  // 气泡里显示的就是 Markdown 预览。判断只认内容、不认来源。
  const md = useMemo(() => looksLikeMarkdown(text), [text]);

  // In a read-only preview, changing the panel width can introduce truncation.
  useLayoutEffect(() => {
    const el = bodyRef.current;
    if (!el || full || !md) { setClamped(false); return; }
    const measure = () => setClamped(el.scrollHeight > el.clientHeight + 1);
    measure();
    if (typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(measure);
    observer.observe(el);
    return () => observer.disconnect();
  }, [text, md, full]);

  const timestamp = msg.ts ? formatDateTime(msg.ts) : "";
  const stamp = `#${ordinal ?? msg.sequence}${timestamp ? "  " + timestamp : ""}`;
  const [date, time] = timestamp.split(" ");
  const day = date && time && date !== formatDateTime(previousTs).split(" ")[0] ? date : null;
  const shortened = !full && !md && visible.length > TRUNCATE_AT;
  const clock = <span className="when" title={stamp}>
    <span className="sr-only">{stamp}</span>
    {time && <time aria-hidden="true" dateTime={msg.ts ?? undefined}>{time}</time>}
  </span>;

  return (
    <>
      <article className={`event ${cls}${chat ? " message-chat" : ""}${animated ? " message-reveal" : ""}${highlighted ? " is-search-hit" : ""}`}
        aria-label={`${msg.who} · ${stamp}`} data-seq={msg.sequence}
        tabIndex={highlighted ? -1 : undefined} aria-current={highlighted ? "location" : undefined}>
        {day && <div className="message-day">{day}</div>}
        {!user && <div className="head">
          <span className="who">{msg.agent ? <AgentToolIcon agent={msg.agent} size={16} /> : <Icon name="spark" />}{msg.who}</span>
          {clock}
        </div>}
        <div
          ref={bodyRef}
          className={`body${md ? " md-body message-prose" : ""}${clamped ? " is-clamped" : ""}`}
          role={revealing ? "button" : undefined}
          tabIndex={revealing ? 0 : undefined}
          aria-label={revealing ? "立即显示完整消息" : undefined}
          aria-busy={revealing || undefined}
          title={revealing ? "立即显示完整消息" : undefined}
          onClick={revealing ? () => { if (!window.getSelection()?.toString()) finish(); } : undefined}
          onKeyDown={revealing ? (e) => {
            if (e.target !== e.currentTarget || e.nativeEvent.isComposing) return;
            if (e.key === "Enter" || e.key === " ") {
              e.preventDefault();
              finish();
            }
          } : undefined}
        >
          {!readable
            ? <span className="muted">（该消息没有可读文本）</span>
            : md
              ? <MessageMarkdown text={visible} compact={!full || revealing} />
              : shortened ? visible.slice(0, TRUNCATE_AT) + "…" : visible}
          {revealing && <span className="message-reveal-cursor" aria-hidden="true" />}
        </div>
        {readable && <div className="message-actions">
          {!revealing && <>
            {shortened || clamped
              ? <button type="button" className="btn ghost small message-more" onClick={() => setOpen(true)}>查看全文</button>
              : null}
            <MessageCopy text={text} label="复制消息" />
            {editor && <button type="button" className="btn ghost icon-button small" title={user ? "重新编辑" : "引用到输入框"}
              aria-label={user ? "重新编辑" : "引用到输入框"} onClick={() => insertMessage(editor, text, !user)}>
              <Icon name={user ? "edit" : "quote"} />
            </button>}
            {!shortened && !clamped && <button type="button" className="btn ghost icon-button small"
              title="查看完整消息" aria-label="查看完整消息" onClick={() => setOpen(true)}><Icon name="maximize" /></button>}
          </>}
          {user && clock}
        </div>}
        {animated && <span className="sr-only" role="status" aria-live="polite" aria-atomic="true">{revealing ? "" : text}</span>}
      </article>
      {open && (
        <MessageModal who={msg.who} stamp={stamp} text={text} previewable={md} onClose={() => setOpen(false)} />
      )}
    </>
  );
}

/** 全文弹窗：整块宽度显示，可复制；是 Markdown 的话默认就停在预览上。 */
function MessageModal({ who, stamp, text, previewable, onClose }: {
  who: string;
  stamp: string;
  text: string;
  previewable: boolean;
  onClose: () => void;
}) {
  const [preview, setPreview] = useState(previewable);

  const copyAll = async () => {
    const ok = await copyToClipboard(text);
    showToast(ok ? "已复制" : "复制失败");
  };

  return (
    <Modal title={`${who} · ${stamp}`} wide onClose={onClose}>
      {previewable && (
        <div className="settings-seg" role="group" aria-label="显示方式" style={{ marginBottom: 12 }}>
          <button className={preview ? "" : "on"} aria-pressed={!preview} onClick={() => setPreview(false)}>原文</button>
          <button className={preview ? "on" : ""} aria-pressed={preview} onClick={() => setPreview(true)}>预览</button>
        </div>
      )}
      {preview ? (
        <div className="md-body message-prose">
          <MessageFileOpen.Provider value={null}><MessageMarkdown text={text} /></MessageFileOpen.Provider>
        </div>
      ) : (
        <div className="msg-full">{text}</div>
      )}
      <DialogActions>
        <button className="btn" onClick={copyAll}>复制全文</button>
        <button className="btn" onClick={onClose}>关闭</button>
      </DialogActions>
    </Modal>
  );
}

/**
 * 看起来像 Markdown 才给预览入口：纯文本硬渲染只会像坏了，而转录里本就有大量
 * 非 Markdown 内容（raw 日志、ANSI、diff、半句话），所以默认永远是「原文」。
 */
export function looksLikeMarkdown(text: string): boolean {
  return /^ {0,3}(?:```|~~~)/m.test(text)                  // 围栏代码块
    || /^#{1,6}\s/m.test(text)               // 标题
    || /^\s*([-*+]|\d+\.)\s/m.test(text)     // 列表
    || /^>\s/m.test(text)                    // 引用
    || /^\s*\|.*\|\s*$/m.test(text)          // 表格
    || /!?\[[^\]\n]*\]\([^)\n]+\)/.test(text)   // 链接或图片
    || /\*\*[^*\n]+\*\*/.test(text)          // 粗体
    || /`[^`\n]+`/.test(text);               // 行内代码
}
