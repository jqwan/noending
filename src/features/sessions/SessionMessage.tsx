import "./sessions.css";
import "./messageReveal.css";
import { useMessageReveal } from "./messageReveal";
import Icon from "../../components/Icon";
import DialogActions from "../../components/DialogActions";
import { useLayoutEffect, useRef, useState } from "react";
import ReactMarkdown from "react-markdown";
import type { Components } from "react-markdown";
import remarkGfm from "remark-gfm";
import { Modal, copyToClipboard } from "../../components/common";
import { showToast } from "../../components/Toast";
import { agentDisplayLabel, formatDateTime } from "./SessionTable";
import type { AgentTool, SessionMessage } from "../../types";

/** 一条会话消息：Conversation 只剩 user | assistant 两种 role 的 prose，
 *  `who` 由调用方给出（用户 / Codex / …）。 */
export interface SessionMessageData {
  sequence: number;
  role: "user" | "assistant";
  content: string;
  ts: string | null;
  who: string;
  /** 只用于模型回复：是否该轮的最终回复。 */
  turnFinal: boolean;
}

/** 消息的展示形状：谁说的由角色决定。 */
export function messageData(m: SessionMessage, agent: AgentTool | null): SessionMessageData {
  return {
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
export default function SessionMessage({ msg, ordinal, highlighted, animate = false, onReveal, chat = false }: {
  msg: SessionMessageData;
  /** 历史消息显示当前对话位置；sequence 仍用于滚动锚点。 */
  ordinal?: number;
  highlighted?: boolean;
  /** 由父层仅为本次新增的助手回复开启；历史不播放。 */
  animate?: boolean;
  /** 正文逐步展示并提交布局后，父层可按跟随状态滚动到底。 */
  onReveal?: () => void;
  /** 聊天展示完整正文，历史仍沿用原有摘要与全文弹窗。 */
  chat?: boolean;
}) {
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

  const cls = msg.role === "user" ? "is-user" : "is-agent";

  // 气泡里显示的就是 Markdown 预览。判断只认内容、不认来源。
  const md = looksLikeMarkdown(text);

  // 只有真的收了角才渐隐。内容本来就短的时候挂一层渐隐，会把最后两行擦掉。
  useLayoutEffect(() => {
    const el = bodyRef.current;
    setClamped(!full && el !== null && el.scrollHeight > el.clientHeight + 1);
  }, [text, md, full]);

  const stamp = `#${ordinal ?? msg.sequence}${msg.ts ? `  ${formatDateTime(msg.ts)}` : ""}`;

  // 整行可点会变成一条与内容无关的宽条，所以热区和悬浮效果都只落在气泡上；
  // 键盘可达靠 role + tabIndex，焦点环由全局的 :focus-visible 给。
  return (
    <>
      <div className={`event ${cls}${chat ? " message-chat" : ""}${animated ? " message-reveal" : ""}${highlighted ? " is-search-hit" : ""}`} data-seq={msg.sequence}
        tabIndex={highlighted ? -1 : undefined} aria-current={highlighted ? "location" : undefined}>
        <div className="head">
          <span className="who">{msg.role === "assistant" && <Icon name="spark" />}{msg.who}</span>
          <span className="when">{stamp}</span>
        </div>
        <div
          ref={bodyRef}
          className={`body${md ? " md-body message-prose" : ""}${readable ? " clickable" : ""}${clamped ? " is-clamped" : ""}`}
          role={readable ? "button" : undefined}
          tabIndex={readable ? 0 : undefined}
          aria-label={revealing ? "立即显示完整消息" : undefined}
          aria-busy={revealing || undefined}
          title={readable ? revealing ? "立即显示完整消息" : "查看完整消息" : undefined}
          onClick={readable ? (e) => {
            // 正文要能拖选复制：点在自己选中的文字上不算「点开」，
            // 否则一次划选就会弹出弹窗。
            if (e.target instanceof Element && e.target.closest("button, a, input, select")) return;
            if ((window.getSelection()?.toString() ?? "") !== "") return;
            if (revealing) finish();
            else setOpen(true);
          } : undefined}
          onKeyDown={readable ? (e) => {
            if (e.target !== e.currentTarget || e.nativeEvent.isComposing) return;
            if (e.key === "Enter" || e.key === " ") {
              e.preventDefault();
              if (revealing) finish();
              else setOpen(true);
            }
          } : undefined}
        >
          {!readable
            ? <span className="muted">（该消息没有可读文本）</span>
            : md
              ? <ReactMarkdown remarkPlugins={[remarkGfm]} components={MD_COMPONENTS}>{visible}</ReactMarkdown>
              : (!full && visible.length > TRUNCATE_AT ? visible.slice(0, TRUNCATE_AT) + "…" : visible)}
          {revealing && <span className="message-reveal-cursor" aria-hidden="true" />}
        </div>
        {animated && <span className="sr-only" role="status" aria-live="polite" aria-atomic="true">{revealing ? "" : text}</span>}
      </div>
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
          {/* 不开 rehype-raw：转录内容不可信，而这个 webview 能直接调 Tauri IPC。
              react-markdown 默认只生成 React 节点、不注入 HTML，这就够了。 */}
          <ReactMarkdown remarkPlugins={[remarkGfm]} components={MD_COMPONENTS}>{text}</ReactMarkdown>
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
  return /^```/m.test(text)                  // 围栏代码块
    || /^#{1,6}\s/m.test(text)               // 标题
    || /^\s*([-*+]|\d+\.)\s/m.test(text)     // 列表
    || /^>\s/m.test(text)                    // 引用
    || /^\s*\|.*\|\s*$/m.test(text)          // 表格
    || /\*\*[^*\n]+\*\*/.test(text)          // 粗体
    || /`[^`\n]+`/.test(text);               // 行内代码
}

/** 刻意退化两个元素（转录是我们不控制的内容）：
 *  a   —— 点链接会把整个应用导航走（也没装外链插件），只留文字；
 *  img —— 不因一条转录去请求远程地址（本地优先不该外连），显示 alt 与 URL。 */
export const MD_COMPONENTS: Components = {
  a: ({ href, children }) => <span className="md-link" title={href}>{children}</span>,
  img: ({ src, alt }) => <span className="md-img">[{alt || "图片"}] {src}</span>,
};
