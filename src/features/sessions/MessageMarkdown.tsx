import { createContext, memo, useContext, useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import ReactMarkdown, { type Components } from "react-markdown";
import remarkGfm from "remark-gfm";
import Icon from "../../components/Icon";
import { copyToClipboard } from "../../components/clipboard";
import { showToast } from "../../components/Toast";
import { fileSyntax } from "../projects/projectFileSyntax";
import { markMarkdown, markedText } from "./messageMatches";

const Pattern = createContext<RegExp | undefined>(undefined);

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

const components: Components = {
  ...MD_COMPONENTS,
  a: ({ href, children }) => <FileReference link raw={href}>
    <MessageFileOpen.Provider value={null}>{children}</MessageFileOpen.Provider>
  </FileReference>,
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

// Unrelated activity and input updates must not re-parse the whole transcript.
export const MessageMarkdown = memo(function MessageMarkdown({ text, compact, pattern }: { text: string; compact?: boolean; pattern?: RegExp }) {
  return <Pattern.Provider value={pattern}>
    <ReactMarkdown remarkPlugins={[remarkGfm]} rehypePlugins={pattern ? [markMarkdown(pattern, !!compact)] : undefined}
      components={compact ? MD_COMPONENTS : components}>{text}</ReactMarkdown>
  </Pattern.Provider>;
});
