import { canOpenPanel } from "../workbench/webAddress";
import { createContext, memo, useContext, useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import ReactMarkdown, { defaultUrlTransform, type Components, type ExtraProps } from "react-markdown";
import remarkGfm from "remark-gfm";
import Icon from "../../components/Icon";
import { copyToClipboard } from "../../components/clipboard";
import { openRemoteUrl } from "../../components/common";
import { showToast } from "../../components/Toast";
import { fileSyntax } from "../projects/projectFileSyntax";
import { markMarkdown, markedText } from "./messageMatches";
import { findInlineReferences, parseExternalUrl, parseMessageLinkOrdinal, parseMessageOrdinal } from "./messageNavigation";
import "./messageLinks.css";

const Pattern = createContext<RegExp | undefined>(undefined);

export type MessageReferenceTarget =
  | { kind: "link"; url: string }
  | { kind: "ordinal"; ordinal: number };

export type MessageReferenceHandler = {
  openPanel?: (url: string) => void;
  canOpenLink: (url: string) => boolean;
  open: (target: MessageReferenceTarget) => void;
};

export const MessageReferenceOpen = createContext<MessageReferenceHandler | null>(null);

// Allow our internal message locator scheme through react-markdown while
// keeping default sanitization for every other protocol.
function safeUrlTransform(value: string) {
  const trimmed = value.trim();
  if (/^noending:\/\/message\//i.test(trimmed)) return trimmed;
  return defaultUrlTransform(value);
}

// Transcript Markdown is untrusted. Never load remote media, navigate the webview
// or interpret embedded HTML. Other readers also use these two overrides.
export const MD_COMPONENTS: Components = {
  a: ({ href, children }) => <span className="md-link" title={href}>{children}</span>,
  img: ({ src, alt }) => <span className="md-img">[{alt || "图片"}] {src}</span>,
};

export function MessageCopy({ text, label }: { text: string; label: string }) {
  const [done, setDone] = useState(false);
  const reset = useRef<number>();
  useEffect(() => () => window.clearTimeout(reset.current), []);
  return <button type="button" className="btn ghost icon-button small" title={done ? "已复制" : label}
    aria-label={done ? "已复制" : label}
    onClick={async () => {
      if (!await copyToClipboard(text)) return showToast("复制失败，请选择文字后复制");
      setDone(true);
      window.clearTimeout(reset.current);
      reset.current = window.setTimeout(() => setDone(false), 1500);
    }}>
    <Icon name={done ? "check" : "copy"} />
  </button>;
}

const extensions: Record<string, string> = { typescript: "ts", javascript: "js", rust: "rs", python: "py" };

function highlight(code: string, language: string, pattern?: RegExp) {
  // Bound DOM growth on pasted logs and generated code.
  if (!language || code.length > 24000) return markedText(code, pattern);
  const lines = code.split("\n");
  if (lines.length > 300) return markedText(code, pattern);
  const ext = extensions[language.toLowerCase()] ?? language;
  const syntax = fileSyntax("block." + ext, lines, 0, lines.length);
  if (!syntax.length) return markedText(code, pattern);
  const parts: ReactNode[] = [];
  let offset = 0, cursor = 0;
  for (const [index, tokens] of syntax.entries()) {
    for (const token of tokens) {
      const start = offset + token.from;
      if (cursor < start) parts.push(markedText(code.slice(cursor, start), pattern));
      cursor = offset + token.to;
      parts.push(<span key={start} data-syntax={token.kind}>{markedText(code.slice(start, cursor), pattern)}</span>);
    }
    offset += lines[index].length + 1;
  }
  parts.push(markedText(code.slice(cursor), pattern));
  return parts;
}

const CodeBlock = memo(function CodeBlock({ code, language }: { code: string; language: string }) {
  const pattern = useContext(Pattern);
  const [wrap, setWrap] = useState(false);
  const content = useMemo(() => highlight(code, language, pattern), [code, language, pattern]);
  return <div className="message-code">
    <div className="message-code-bar">
      <span className="truncate">{language || "代码"}</span>
      <button type="button" className="btn ghost icon-button small" aria-label="代码自动换行"
        title={wrap ? "取消自动换行" : "自动换行"} aria-pressed={wrap} onClick={() => setWrap(!wrap)}>
        <Icon name="wrapText" />
      </button>
      {/* Markdown adds a trailing line break to the code node. */}
      <MessageCopy label="复制代码" text={code.replace(/\n$/, "")} />
    </div>
    <pre className={wrap ? "wrap" : ""} tabIndex={0}><code>{content}</code></pre>
  </div>;
});

export const MessageFileOpen = createContext<((path: string) => void) | null>(null);

// Only recognize likely file references. No path is looked up before a click,
// and the project reader still resolves and authorizes the actual location.
function fileReference(raw: string, link: boolean) {
  let value = raw.trim();
  if (link) {
    try { value = decodeURIComponent(value); } catch { return; }
  }
  value = value.replace(/#L(\d+)(?:C(\d+))?$/i, (_, line, col) => ":" + line + (col ? ":" + col : ""));
  const path = value.replace(/:\d+(?::\d+)?$/, "");
  if (!path || path.length > 4096 || /^[\\/]{2}/.test(path) ||
      /[:?#*<>"|\u0000-\u001f\u007f]/.test(path.replace(/^[a-z]:[\\/]/i, ""))) return;
  if (!link && /\s/.test(path) && !/^(?:[a-z]:)?[./\\]/i.test(path)) return;
  if (/[\\/][^\\/]+\.[\w-]+$/.test(path) ||
      /\.(?:md|toml|jsonc?|tsx?|jsx?|rs|go|py|java|swift|css|html|yaml|yml|sh|sql|txt|vue|c|cpp|h)$/i.test(path)) return value;
}

function FileReference({ raw, link = false, children }: { raw?: string; link?: boolean; children: ReactNode }) {
  const open = useContext(MessageFileOpen);
  const path = open && raw && fileReference(raw, link);
  if (!open || !path) return link ? <span className="md-link" title={raw}>{children}</span> : children;
  return <button type="button" className="message-file" title={"在文件栏打开 " + path} aria-label={link ? undefined : raw}
    onClick={() => { if (!window.getSelection()?.toString()) open(path); }}>{children}</button>;
}

// A saved workbench tab can outlive the message that opened it.
function ExternalLink({ href, children }: { href: string; children: ReactNode }) {
  const openPanel = useContext(MessageReferenceOpen)?.openPanel;
  const url = openPanel && new URL(href);
  return <>
    <button type="button" className="md-link message-link message-link-external"
      title={"在浏览器打开 " + href}
      onClick={() => {
        if (!window.getSelection()?.toString()) void openRemoteUrl(href);
      }}>
      {children}<Icon name="arrowUpRight" className="message-link-icon" />
    </button>
    {openPanel && url && canOpenPanel(url) && <button type="button" className="message-link message-panel-link"
      title="在右侧打开" aria-label={"在右侧打开 " + url.host}
      onClick={() => { if (!window.getSelection()?.toString()) openPanel(href); }}>
      <Icon name="splitView" className="message-link-icon" />
    </button>}
  </>;
}

function MessageLink({ target, title, children }: {
  target: MessageReferenceTarget; title: string; children: ReactNode;
}) {
  const refs = useContext(MessageReferenceOpen);
  if (!refs) return <span className="md-link is-disabled" title={title}>{children}</span>;
  return <button type="button" className="md-link message-link message-link-message" title={title}
    onClick={() => {
      if (!window.getSelection()?.toString()) refs.open(target);
    }}>
    <Icon name="link" className="message-link-icon" />{children}
  </button>;
}

function ReferenceLink({ raw, allowFile, children }: { raw?: string; allowFile: boolean; children: ReactNode }) {
  const refs = useContext(MessageReferenceOpen);
  const content = <MessageFileOpen.Provider value={null}>
    <MessageReferenceOpen.Provider value={null}>{children}</MessageReferenceOpen.Provider>
  </MessageFileOpen.Provider>;
  const trimmed = raw?.trim() ?? "";
  if (trimmed) {
    const external = parseExternalUrl(trimmed);
    if (external) return <ExternalLink href={external}>{content}</ExternalLink>;
    if (/^noending:/i.test(trimmed)) {
      if (refs?.canOpenLink(trimmed)) {
        const ordinal = parseMessageLinkOrdinal(trimmed);
        return <MessageLink target={{ kind: "link", url: trimmed }}
          title={ordinal ? `打开消息链接（第 ${ordinal} 条）` : "打开消息链接"}>{content}</MessageLink>;
      }
      return <span className="md-link is-disabled" title="无法打开此消息链接">{content}</span>;
    }
    const ordinal = parseMessageOrdinal(trimmed);
    if (ordinal !== undefined) {
      if (refs) {
        return <MessageLink target={{ kind: "ordinal", ordinal }}
          title={`定位到本会话第 ${ordinal} 条消息`}>{content}</MessageLink>;
      }
      return <span className="md-link" title={raw}>{content}</span>;
    }
  }
  if (allowFile) return <FileReference link raw={raw}>{content}</FileReference>;
  return <span className="md-link" title={raw}>{content}</span>;
}

type Element = NonNullable<ExtraProps["node"]>;

// Turn explicit message locators and unambiguous same-session message citations
// in plain text nodes into links before rendering through the safe `a` override.
function linkMessageReferences() {
  function visit(parent: Pick<Element, "children">) {
    const next: Element["children"] = [];
    for (const node of parent.children) {
      if (node.type === "element") {
        // GFM sometimes includes the sentence-ending punctuation in a bare URL.
        const label = node.children[0];
        if (node.tagName === "a" && node.children.length === 1 && label?.type === "text" &&
            /^https?:\/\//i.test(label.value) && parseExternalUrl(label.value) === parseExternalUrl(String(node.properties.href))) {
          const hit = findInlineReferences(label.value)[0];
          if (hit?.kind === "url" && hit.to < label.value.length) {
            next.push({ ...node, properties: { href: hit.href }, children: [{ type: "text", value: hit.value }] });
            next.push({ type: "text", value: label.value.slice(hit.to) });
            continue;
          }
        }
        if (node.tagName === "code" || node.tagName === "pre" || node.tagName === "a") {
          next.push(node);
          continue;
        }
        visit(node);
        next.push(node);
        continue;
      }
      if (node.type !== "text") { next.push(node); continue; }
      const refs = findInlineReferences(node.value);
      if (!refs.length) { next.push(node); continue; }
      let offset = 0;
      for (const ref of refs) {
        if (ref.from > offset) next.push({ type: "text", value: node.value.slice(offset, ref.from) });
        const href = ref.kind === "url" ? ref.href : ref.kind === "link" ? ref.value : `#msg-${ref.ordinal}`;
        next.push({
          type: "element",
          tagName: "a",
          properties: { href },
          children: [{ type: "text", value: ref.value }],
        });
        offset = ref.to;
      }
      if (offset < node.value.length) next.push({ type: "text", value: node.value.slice(offset) });
    }
    parent.children = next;
  }
  return visit;
}

const compactComponents: Components = {
  ...MD_COMPONENTS,
  a: ({ href, children }) => <ReferenceLink raw={href} allowFile={false}>{children}</ReferenceLink>,
};

const components: Components = {
  ...MD_COMPONENTS,
  a: ({ href, children }) => <ReferenceLink raw={href} allowFile>{children}</ReferenceLink>,
  code: function InlineCode({ children }) {
    const pattern = useContext(Pattern);
    return <FileReference raw={typeof children === "string" ? children : undefined}>
      <code>{typeof children === "string" ? markedText(children, pattern) : children}</code>
    </FileReference>;
  },
  pre: ({ node, children }) => {
    const block = node?.children[0];
    if (block?.type !== "element" || block.tagName !== "code") return <pre>{children}</pre>;
    const raw = block.children[0];
    if (raw?.type !== "text") return <pre>{children}</pre>;
    const language = /(?:^|\s)language-([^\s,]+)/.exec(String(block.properties.className ?? ""))?.[1] ?? "";
    return <CodeBlock language={language} code={raw.value} />;
  },
  table: ({ children }) => <div className="message-table" tabIndex={0}><table>{children}</table></div>,
};

const BASE_REHYPE_PLUGINS = [linkMessageReferences];

/** Render clickable HTTP(S) URLs and explicit message references inside plain-text messages. */
export function InlineMessageText({ text, pattern, truncated = false }: {
  text: string; pattern?: RegExp; truncated?: boolean;
}) {
  const found = useMemo(() => {
    const all = findInlineReferences(text);
    return truncated ? all.filter(ref => ref.to < text.length) : all;
  }, [text, truncated]);
  if (!found.length) return <>{markedText(text, pattern)}</>;
  const parts: ReactNode[] = [];
  let offset = 0;
  for (const ref of found) {
    if (ref.from > offset) parts.push(markedText(text.slice(offset, ref.from), pattern));
    const raw = ref.kind === "ordinal" ? `#msg-${ref.ordinal}` : ref.kind === "url" ? ref.href : ref.value;
    parts.push(<ReferenceLink key={ref.from} raw={raw} allowFile={false}>{markedText(ref.value, pattern)}</ReferenceLink>);
    offset = ref.to;
  }
  if (offset < text.length) parts.push(markedText(text.slice(offset), pattern));
  return <>{parts}</>;
}

// Unrelated activity and input updates must not re-parse the whole transcript.
export const MessageMarkdown = memo(function MessageMarkdown({ text, compact, pattern }: { text: string; compact?: boolean; pattern?: RegExp }) {
  const rehypePlugins = useMemo(
    () => pattern ? [linkMessageReferences, markMarkdown(pattern, !!compact)] : BASE_REHYPE_PLUGINS,
    [pattern, compact],
  );
  return <Pattern.Provider value={pattern}>
    <ReactMarkdown remarkPlugins={[remarkGfm]} rehypePlugins={rehypePlugins} urlTransform={safeUrlTransform}
      components={compact ? compactComponents : components}>{text}</ReactMarkdown>
  </Pattern.Provider>;
});
