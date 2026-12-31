import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { useLoadingDelay } from "../../hooks/useLoadingDelay";
import PanelToggle from "../../components/PanelToggle";
import { fileSyntax, type FileToken } from "./projectFileSyntax";
import ProjectFileName from "./ProjectFileName";
import { useProjectFilePreview } from "./useProjectFilePreview";
import { copyToClipboard, submitsOnEnter } from "../../components/common";
import EmptyState from "../../components/EmptyState";
import Icon from "../../components/Icon";
import Notice from "../../components/Notice";
import { showToast } from "../../components/Toast";
import { viewState } from "../../hooks/useViewState";
import type { WorkspacePath } from "../../types";

export interface FileLocation {
  rootId: string;
  path: string[];
  line: number;
  column: number;
}

export type FileJump = { location: FileLocation; scroll?: SavedScroll };

export function formatFilePath(root: string, path: string[]) {
  const separator = /^(?:[a-z]:|\\\\)/i.test(root) ? "\\" : "/";
  const base = separator === "\\" ? root.replaceAll("/", "\\") : root;
  const prefix = base.endsWith(separator) ? base : base + separator;
  return prefix + path.join(separator);
}

const bytes = new Intl.NumberFormat("zh-CN");
const lineHeight = 20;
const overscan = 8;
const noMatches: number[] = [];

type Viewport = { top: number; height: number };
type SavedScroll = { top: number; left: number };

function lowerBound(values: number[], target: number) {
  let low = 0;
  let high = values.length;
  while (low < high) {
    const middle = (low + high) >>> 1;
    if (values[middle] < target) low = middle + 1;
    else high = middle;
  }
  return low;
}

function findOffsets(text: string, query: string, limit = Infinity): number[] {
  if (!query) return [];
  const literal = query.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
  const pattern = new RegExp(literal, "giu");
  const results: number[] = [];
  for (let match = pattern.exec(text); match; match = pattern.exec(text)) {
    results.push(match.index);
    if (results.length === limit) break;
  }
  return results;
}

function TextLine({ text, start, activeMatch, matches, matchLength, column, tokens }: {
  tokens?: FileToken[];
  text: string;
  start: number;
  activeMatch: number | undefined;
  matches: number[];
  matchLength: number;
  column: number | null;
}) {
  const offsets: number[] = [];
  const end = start + text.length;
  let index = lowerBound(matches, start);
  // One unbroken line can contain almost the entire preview. Bound the highlights
  // on that line and render an active result even when it lies past those highlights.
  while (index < matches.length && matches[index] < end && offsets.length < 80) {
    offsets.push(matches[index++] - start);
  }
  if (activeMatch !== undefined && activeMatch >= start && activeMatch < end
    && offsets[offsets.length - 1] !== activeMatch - start && !offsets.includes(activeMatch - start)) {
    offsets.push(activeMatch - start);
  }

  if (!offsets.length && column === null && !tokens?.length) return <>{text}</>;
  const parts: React.ReactNode[] = [];
  let cursor = 0;
  let tokenIndex = 0;
  // The marked ranges own their text, even when a match covers several tokens.
  // Emit syntax spans only in the gaps, advancing each token at most once.
  function appendUntil(end: number) {
    while (tokens && tokenIndex < tokens.length && tokens[tokenIndex].from < end) {
      const token = tokens[tokenIndex];
      if (token.from > cursor) parts.push(text.slice(cursor, token.from));
      const left = Math.max(cursor, token.from);
      const right = Math.min(end, token.to);
      if (right > left) {
        parts.push(<span key={`token-${left}`} data-syntax={token.kind}>{text.slice(left, right)}</span>);
        cursor = right;
      }
      if (token.to > end) break;
      tokenIndex++;
    }
    if (end > cursor) parts.push(text.slice(cursor, end));
    cursor = end;
  }
  let caret = column === null ? null : Math.min(text.length, column - 1);
  if (caret && (text.codePointAt(caret - 1) ?? 0) > 0xffff) caret--;
  const caretLength = caret !== null && (text.codePointAt(caret) ?? 0) > 0xffff ? 2 : 1;
  const character = caret === null ? null : <span className="project-files-character" data-file-column
    key={`column-${caret}`}>{text.slice(caret, caret + caretLength)}</span>;
  for (const offset of offsets) {
    if (caret !== null && caret >= cursor && caret < offset) {
      appendUntil(caret);
      parts.push(character);
      cursor = caret + caretLength;
    }
    const active = start + offset === activeMatch;
    const containsCaret = caret !== null && caret >= offset && caret < offset + matchLength;
    appendUntil(offset);
    parts.push(<mark key={offset} data-file-column={active || containsCaret ? true : undefined}
        className={active ? "project-files-match-current" : undefined}>{text.slice(offset, offset + matchLength)}</mark>);
    cursor = offset + matchLength;
  }
  if (caret !== null && caret >= cursor) {
    appendUntil(caret);
    parts.push(character);
    cursor = caret + caretLength;
  }
  appendUntil(text.length);
  return <>{parts}</>;
}

function TextPreview({ text, lineStarts, file, jump, appliedJump, scrollKey, matches, query, activeMatch, onPosition }: {
  text: string;
  lineStarts: number[];
  file: FileLocation;
  jump: FileJump | null;
  appliedJump: React.MutableRefObject<FileJump | null>;
  scrollKey: string;
  matches: number[];
  query: string;
  activeMatch: number | undefined;
  onPosition: (line: number, column: number, scroll?: boolean) => void;
}) {
  const lines = useMemo(() => text.split("\n"), [text]);
  const [viewport, setViewport] = useState<Viewport>({ top: 0, height: 260 });
  const scrollRef = useRef<HTMLDivElement>(null);
  const columnJump = useRef(appliedJump.current);
  const wasHidden = useRef(false);

  // 快速滚动后立即切走，最后一次 scroll 可能延迟到隐藏之后才送达。
  // 切回时在绘制前按真实滚动位置补齐虚拟行，不等待 ResizeObserver。
  useLayoutEffect(() => {
    const container = scrollRef.current;
    if (!container) return;
    const hidden = Boolean(container.closest("[hidden]"));
    if (wasHidden.current && !hidden && container.clientHeight) {
      const top = container.scrollTop;
      const height = container.clientHeight;
      if (top !== viewport.top || height !== viewport.height) setViewport({ top, height });
      viewState.set(scrollKey, { top, left: container.scrollLeft });
    }
    wasHidden.current = hidden;
  });

  useLayoutEffect(() => {
    const container = scrollRef.current;
    if (!container) return;
    const saved = viewState.get(scrollKey) as SavedScroll | undefined;
    if (saved) {
      container.scrollTop = saved.top;
      container.scrollLeft = saved.left;
    }
    const measure = () => {
      // 隐藏时浏览器会报告零尺寸和零滚动位置，保留当前虚拟行直到再次可见。
      if (!container.closest("[hidden]")) setViewport({ top: container.scrollTop, height: container.clientHeight || 260 });
    };
    measure();
    const observer = typeof ResizeObserver === "undefined" ? null : new ResizeObserver(measure);
    observer?.observe(container);
    return () => observer?.disconnect();
  }, [scrollKey]);

  useLayoutEffect(() => {
    const container = scrollRef.current;
    if (!jump || appliedJump.current === jump || !container) return;
    const { location } = jump;
    if (location.rootId !== file.rootId || (!jump.scroll && location.line > lines.length)
      || location.path.length !== file.path.length || location.path.some((segment, index) => segment !== file.path[index])) return;
    appliedJump.current = jump;
    const height = container.clientHeight || 260;
    container.scrollTop = jump.scroll?.top ?? Math.max(0, (location.line - 1) * lineHeight - Math.floor(height / 3 / lineHeight) * lineHeight);
    container.scrollLeft = jump.scroll?.left ?? 0;
    setViewport({ top: container.scrollTop, height });
    viewState.set(scrollKey, { top: container.scrollTop, left: container.scrollLeft });
  }, [jump, file.rootId, file.path, lines.length, scrollKey]);

  useLayoutEffect(() => {
    const container = scrollRef.current;
    if (!jump || jump.scroll || appliedJump.current !== jump || columnJump.current === jump || !container) return;
    const column = container.querySelector<HTMLElement>(".project-files-line[data-current] [data-file-column]");
    if (!column) return;
    columnJump.current = jump;
    const bounds = container.getBoundingClientRect();
    const target = column.getBoundingClientRect();
    if (target.right > bounds.right) {
      container.scrollLeft += target.right - bounds.right + lineHeight;
      viewState.set(scrollKey, { top: container.scrollTop, left: container.scrollLeft });
    }
  }, [jump, viewport, scrollKey]);

  const start = Math.min(lines.length - 1, Math.max(0, Math.floor(viewport.top / lineHeight) - overscan));
  const end = Math.min(lines.length, Math.ceil((viewport.top + viewport.height) / lineHeight) + overscan);
  const name = file.path[file.path.length - 1];
  const syntax = useMemo(() => fileSyntax(name, lines, start, end), [name, lines, start, end]);
  return <div className="project-files-content" role="region" aria-label="预览内容" tabIndex={0} dir="ltr" ref={scrollRef}
    onScroll={event => {
      const container = event.currentTarget;
      if (container.closest("[hidden]")) return;
      setViewport({ top: container.scrollTop, height: container.clientHeight || 260 });
      viewState.set(scrollKey, { top: container.scrollTop, left: container.scrollLeft });
    }}>
    <div className="project-files-lines" style={{
      paddingBlockStart: start * lineHeight, paddingBlockEnd: (lines.length - end) * lineHeight,
      "--project-file-line-height": `${lineHeight}px`, "--project-file-digits": String(lines.length).length,
    } as React.CSSProperties}>
      {lines.slice(start, end).map((line, offset) => {
        const number = start + offset + 1;
        const selected = file.line === number;
        return <div className="project-files-line" key={number} data-current={selected || undefined}>
          <button type="button" className="project-files-line-number" tabIndex={-1}
            aria-label={`第 ${number} 行`} aria-current={selected ? "location" : undefined}
            onClick={() => onPosition(number, 1)}>{number}</button>
          <code>
            <TextLine tokens={syntax[offset]} text={line} start={lineStarts[number - 1]} activeMatch={activeMatch}
              matches={matches} matchLength={query.length} column={selected ? file.column : null} />
            {/* Native multi-line selections skip empty flex rows without a line break. */}
            {!line && <br />}
          </code>
        </div>;
      })}
    </div>
  </div>;
}

export default function ProjectFileReader({ projectId, root, file, jump, scrollKey, multipleRoots, onPosition, onBack, onShowTree, onClose, treeId, treeHidden, onToggleTree }: {
  projectId: string;
  root: WorkspacePath;
  file: FileLocation;
  jump: FileJump | null;
  scrollKey: string;
  multipleRoots: boolean;
  onPosition: (line: number, column: number, scroll?: boolean) => void;
  onBack?: () => void;
  onShowTree: () => void;
  onClose: () => void;
  treeId: string;
  treeHidden: boolean;
  onToggleTree: () => void;
}) {
  const reader = useRef<HTMLDivElement>(null);
  const restoreReaderFocus = useRef(false);
  const appliedJump = useRef<FileJump | null>(null);
  const previousRevision = useRef<string | null>(null);
  const { preview, changed, error, recovered, hasRead, loading, reload } = useProjectFilePreview(projectId, root.id, file.path, reader);
  const pending = useLoadingDelay(loading && !hasRead);
  useLayoutEffect(() => {
    if (loading || !restoreReaderFocus.current) return;
    restoreReaderFocus.current = false;
    // The focused reload button just left the DOM. A different focused control
    // owns the keyboard if the reader moved on before this commit.
    if (document.activeElement === document.body) {
      const target = reader.current?.querySelector<HTMLElement>(".project-files-content") ?? reader.current;
      if (target && !target.closest("[hidden]") && target.checkVisibility?.() !== false) target.focus({ preventScroll: true });
    }
  }, [loading, preview]);
  useLayoutEffect(() => {
    // A path jump can focus the reader before its text has finished loading.
    if (preview && document.activeElement === reader.current) {
      reader.current?.querySelector<HTMLElement>(".project-files-content")?.focus({ preventScroll: true });
    }
  }, [preview]);
  const [toolbar, setToolbar] = useState<"jump" | "find" | null>(null);
  const [jumpInput, setJumpInput] = useState("");
  const [jumpError, setJumpError] = useState<string | null>(null);
  const [query, setQuery] = useState("");
  const [matchIndex, setMatchIndex] = useState(-1);
  const toolInput = useRef<HTMLInputElement>(null);
  const findButton = useRef<HTMLButtonElement>(null);
  const goButton = useRef<HTMLButtonElement>(null);
  const fileName = file.path[file.path.length - 1];
  const fullPath = formatFilePath(root.canonical_path, file.path);
  const rootName = root.canonical_path.split(/[\\/]/).filter(Boolean).pop() ?? root.canonical_path;
  const parent = [...(multipleRoots ? [rootName] : []), ...file.path.slice(0, -1)].join("/");
  const position = `第 ${file.line} 行，第 ${file.column} 列`;

  const text = useMemo(() => preview?.kind === "text"
    ? (preview.text ?? "").replace(/\r\n?/g, "\n") : null, [preview]);
  const lineStarts = useMemo(() => {
    const offsets = [0];
    if (text !== null) {
      for (let i = 0; i < text.length; i++) {
        if (text[i] === "\n") offsets.push(i + 1);
      }
    }
    return offsets;
  }, [text]);
  useLayoutEffect(() => {
    if (!preview || previousRevision.current === preview.revision) return;
    const firstRead = previousRevision.current === null;
    previousRevision.current = preview.revision;
    if (firstRead || text === null) return;
    const line = Math.min(file.line, lineStarts.length);
    const end = line < lineStarts.length ? lineStarts[line] - 1 : text.length;
    const column = Math.min(file.column, end - lineStarts[line - 1] + 1);
    if (line !== file.line || column !== file.column) onPosition(line, column);
  }, [preview, text, lineStarts, file.line, file.column, onPosition]);

  const matches = useMemo(() => toolbar === "find" && text ? findOffsets(text, query) : noMatches, [toolbar, text, query]);
  const selectedMatch = Math.min(Math.max(0, matchIndex), matches.length - 1);
  const activeMatch = matches[selectedMatch];
  const visibleText = Boolean(text);

  function positionMatch(index: number, offsets = matches) {
    const offset = offsets[index];
    if (offset === undefined) return;
    const line = lowerBound(lineStarts, offset + 1);
    setMatchIndex(index);
    onPosition(line, offset - lineStarts[line - 1] + 1, true);
  }

  function nextMatch(delta: number) {
    if (matches.length) positionMatch((selectedMatch + delta + matches.length) % matches.length);
  }

  function closeTool() {
    const trigger = toolbar === "find" ? findButton.current : goButton.current;
    setToolbar(null);
    trigger?.focus();
  }

  function openJump() {
    setJumpInput(String(file.line));
    setJumpError(null);
    setToolbar("jump");
  }

  useEffect(() => {
    if (toolbar) {
      toolInput.current?.focus();
      toolInput.current?.select();
    }
  }, [toolbar]);

  async function copyLocation(path: string) {
    const suffix = text && file.line <= lineStarts.length ? `:${file.line}:${file.column}` : "";
    showToast(await copyToClipboard(path + suffix) ? "已复制位置" : "无法复制位置");
  }

  return <div className="project-files-reader" data-citation={fullPath} ref={reader} tabIndex={-1} onKeyDown={event => {
    if (event.nativeEvent.isComposing || event.nativeEvent.keyCode === 229) return;
    const key = event.key.toLowerCase();
    if (visibleText && (event.metaKey || event.ctrlKey) && !event.altKey && !event.shiftKey && (key === "f" || key === "g")) {
      event.preventDefault();
      event.stopPropagation();
      if (toolbar === (key === "f" ? "find" : "jump")) {
        toolInput.current?.focus();
        toolInput.current?.select();
      } else if (key === "g") openJump();
      else setToolbar("find");
    } else if (!toolbar && event.key === "Backspace" && !event.altKey && !event.metaKey && !event.ctrlKey) {
      event.preventDefault();
      event.stopPropagation();
      onShowTree();
    } else if (event.key === "Escape" && toolbar) {
      event.preventDefault();
      event.stopPropagation();
      closeTool();
    }
  }}>
    <header className="project-files-preview-header">
      <div className="project-files-nav">
        <button type="button" className="btn ghost small project-files-show-tree" title="返回目录 (Backspace)"
          aria-label="返回目录" aria-keyshortcuts="Backspace" onClick={onShowTree}><Icon name="chevronLeft" />目录</button>
        {onBack && <button type="button" className="btn ghost small icon-button" title="返回上一位置"
          aria-label="返回上一位置" onClick={onBack}><Icon name="undo" /></button>}
      </div>
      <div className="project-files-preview-title" title={preview ? `${fullPath} · ${bytes.format(preview.size)} 字节` : fullPath}>
        <Icon name="file" />
        {parent && <span className="project-files-parent small muted"><bdi dir="ltr">{parent} /</bdi></span>}
        <h3 aria-label={fileName}><ProjectFileName name={fileName} /></h3>
      </div>
      <div className="project-files-reader-actions" role="group" aria-label="文件操作">
        {visibleText && <button type="button" className="btn ghost small project-files-line-jump" title={`${position} · 跳到行 (⌘/Ctrl+G)`}
          aria-label="跳到行" aria-keyshortcuts="Meta+g Control+g" aria-description={position} aria-expanded={toolbar === "jump"} ref={goButton}
          onClick={() => {
            if (toolbar === "jump") closeTool();
            else openJump();
          }}>{file.line}:{file.column}</button>}
        <button type="button" className="btn ghost small icon-button" title="查找 (⌘/Ctrl+F)"
          aria-label="查找" aria-keyshortcuts="Meta+f Control+f" aria-expanded={toolbar === "find"} disabled={!visibleText} ref={findButton}
          onClick={() => toolbar === "find" ? closeTool() : setToolbar("find")}><Icon name="search" /></button>
        <button type="button" className="btn ghost small icon-button" title="复制位置" aria-label="复制位置"
          onClick={() => void copyLocation(multipleRoots ? fullPath : file.path.join("/"))}><Icon name="copy" /></button>
        <PanelToggle side="right" label="文件目录" open={!treeHidden} controls={treeId} onToggle={onToggleTree} />
        <button type="button" className="btn ghost small icon-button" title="关闭文件预览" aria-label="关闭文件预览" onClick={onClose}><Icon name="close" /></button>
      </div>
    </header>
    {toolbar === "jump" && <form className="project-files-reader-tool" onSubmit={event => {
      event.preventDefault();
      const match = /^(\d+)(?::(\d+))?$/.exec(jumpInput.trim());
      const line = Number(match?.[1]);
      const column = match?.[2] === undefined ? 1 : Number(match[2]);
      if (!Number.isSafeInteger(line) || line < 1 || !Number.isSafeInteger(column) || column < 1) {
        setJumpError("请输入正整数行号，可加冒号和列号。");
      } else if (line > lineStarts.length) {
        setJumpError(`当前预览只有 ${lineStarts.length} 行。`);
      } else {
        onPosition(line, column, true);
        setToolbar(null);
        reader.current?.querySelector<HTMLElement>(".project-files-content")?.focus({ preventScroll: true });
      }
    }}>
      <input type="text" aria-label="行号或行列" placeholder="行号[:列号]" ref={toolInput} value={jumpInput}
        onChange={event => { setJumpInput(event.target.value); setJumpError(null); }}
        onKeyDown={event => { if (event.key === "Enter" && !submitsOnEnter(event)) event.preventDefault(); }} />
      <button type="submit" className="btn small">跳转</button>
      <button type="button" className="btn ghost small icon-button" aria-label="关闭跳转" title="关闭跳转 (Esc)" onClick={closeTool}><Icon name="close" /></button>
      {jumpError && <span className="small danger" role="alert">{jumpError}</span>}
    </form>}
    {toolbar === "find" && <div className="project-files-reader-tool">
      <input type="search" aria-label="查找文本" placeholder="查找文本" maxLength={256} ref={toolInput} value={query}
        onChange={event => {
          const value = event.target.value;
          const found = text ? findOffsets(text, value, 1) : noMatches;
          setQuery(value);
          setMatchIndex(-1);
          positionMatch(0, found);
        }} onKeyDown={event => {
          if (submitsOnEnter(event)) {
            event.preventDefault();
            nextMatch(event.shiftKey ? -1 : 1);
          }
        }} />
      {query && <span className="small muted" role="status">{matches.length
        ? `${selectedMatch + 1} / ${matches.length}` : "无匹配"}</span>}
      <button type="button" className="btn ghost small icon-button" aria-label="上一个匹配" title="上一个匹配"
        disabled={!matches.length} onClick={() => nextMatch(-1)}><Icon name="arrowUp" /></button>
      <button type="button" className="btn ghost small icon-button" aria-label="下一个匹配" title="下一个匹配"
        disabled={!matches.length} onClick={() => nextMatch(1)}><Icon name="arrowDown" /></button>
      <button type="button" className="btn ghost small icon-button" aria-label="关闭查找" title="关闭查找 (Esc)" onClick={closeTool}><Icon name="close" /></button>
    </div>}
    {pending && loading && !hasRead && !error && !recovered && <p role="status" className="project-files-preview-status small muted">正在读取文件…</p>}
    {(changed || recovered || error !== null) && <Notice className="project-files-update" tone={error ? "warning" : "info"}
      role={error ? "alert" : "status"}>
      <span>{error ?? (recovered ? "文件已可读取。" : "磁盘上的文件已更改。")}</span>
      <button className="btn small" type="button" aria-disabled={loading} onClick={event => {
        if (loading) return;
        const button = event.currentTarget;
        reload(() => { restoreReaderFocus.current = document.activeElement === button; });
      }}>
        {loading ? "正在读取…" : hasRead ? "重新载入" : "重试"}
      </button>
    </Notice>}
    {preview?.kind === "binary" && <EmptyState title="二进制文件" hint="无法预览为文本。" />}
    {text === "" && !preview?.truncated && <EmptyState title="空文件" />}
    {preview?.truncated && <Notice tone="info" className="project-files-truncated" role="status">显示文件开头，后续内容已截断。</Notice>}
    {text !== null && file.line > lineStarts.length && <Notice tone="warning" role="status" className="project-files-truncated">
      请求的第 {file.line} 行超出当前预览的 {lineStarts.length} 行。
    </Notice>}
    {text && <TextPreview appliedJump={appliedJump} text={text} lineStarts={lineStarts} file={file} jump={jump} scrollKey={scrollKey} matches={matches}
      activeMatch={activeMatch} query={query} onPosition={onPosition} />}
  </div>;
}
