import { useCallback, useLayoutEffect, useMemo, useRef, useState, type RefObject } from "react";
import Icon from "../../components/Icon";
import PopupMenu, { PopupMenuItem } from "../../components/PopupMenu";
import { submitsOnEnter } from "../../components/common";
import type { SessionMessageMark } from "../../types";

/** 距底部多少像素算「在最新处」。 */
export const AT_LATEST_SLACK = 24;
/** 导航条刻度的固定间距：不按消息位置等比压缩，再长的会话也不会挤成一条线。 */
const RAIL_PITCH = 12;
/** 阶梯首尾各留的边。 */
const RAIL_INSET = 7;
/** 高亮刻度和轨道边缘之间的余量。 */
const RAIL_MARGIN = 24;
/** 阅读线离视口顶部最多这么远。 */
const READING_LINE_MAX = 96;

/**
 * 视口里某条水平线上那条消息。滚动帧是热路径：先按坐标命中（嵌套元素也能落到正确的行上），
 * 没命中就二分——行本来就是有序的，二分只要 log n 次读，而每次读都要强制一次布局。
 */
export function rowAtLine(node: HTMLElement, line: number): HTMLElement | null {
  const box = node.getBoundingClientRect();
  if (typeof document.elementsFromPoint === "function" && box.width > 0) {
    for (const element of document.elementsFromPoint(box.left + box.width / 2, line)) {
      const row = element instanceof HTMLElement ? element.closest<HTMLElement>("[data-seq]") : null;
      if (row !== null && node.contains(row)) return row;
    }
  }
  const rows = node.querySelectorAll<HTMLElement>("[data-seq]");
  let low = 0;
  let high = rows.length;
  while (low < high) {
    const middle = (low + high) >> 1;
    if (rows[middle].getBoundingClientRect().bottom > line) high = middle;
    else low = middle + 1;
  }
  return rows[low] ?? null;
}

export function JumpToLatest({ fresh, onClick, disabled }: {
  fresh: boolean; onClick: () => void; disabled?: boolean;
}) {
  return <button type="button" className="btn small conversation-jump" aria-label="跳到最新"
    title="跳到最新" disabled={disabled} onClick={onClick}>
    {fresh && <span role="status">有新消息</span>}
    <Icon name="arrowDown" />
  </button>;
}

type NavProps = {
  scrollerRef: RefObject<HTMLDivElement | null>;
  marks: SessionMessageMark[];
  ordinalBySeq: Map<number, number>;
  reachesTail: boolean;
  busyMark: number | null;
  onJump: (ordinal: number) => void;
};

function labelOf(mark: SessionMessageMark) {
  return mark.preview || `第 ${mark.ordinal} 条消息`;
}

// Map a reading position to its question even inside an expanded turn.
function questionAt(marks: SessionMessageMark[], ordinal: number) {
  let low = 0, high = marks.length;
  while (low < high) {
    const mid = (low + high) >> 1;
    if (marks[mid].ordinal <= ordinal) low = mid + 1;
    else high = mid;
  }
  return Math.max(0, low - 1);
}

export default function ConversationNav({ scrollerRef, marks, ordinalBySeq, busyMark, onJump, reachesTail }: NavProps) {
  const [active, setActive] = useState(marks.length - 1);
  const [preview, setPreview] = useState<number>();
  const [open, setOpen] = useState(false);
  const [filter, setFilter] = useState("");
  const input = useRef<HTMLInputElement>(null);
  const results = useMemo(() => {
    if (!open) return [];
    if (!filter.trim()) return marks;
    const terms = filter.toLocaleLowerCase().trim().split(/\s+/);
    return marks.filter(mark => {
      const text = `#${mark.ordinal} ${labelOf(mark)}`.toLocaleLowerCase();
      return terms.every(term => text.includes(term));
    });
  }, [open, filter, marks]);
  const [offset, setOffset] = useState(0);
  const railRef = useRef<HTMLDivElement>(null);
  const menuRef = useRef<HTMLButtonElement>(null);
  const loaded = useMemo(() => new Set(ordinalBySeq.values()), [ordinalBySeq]);
  const height = (marks.length - 1) * RAIL_PITCH + 2 * RAIL_INSET;
  const syncActive = useCallback(() => {
    const node = scrollerRef.current;
    if (!node) return;
    if (reachesTail && node.scrollHeight - node.scrollTop - node.clientHeight <= AT_LATEST_SLACK) {
      setActive(marks.length - 1);
      return;
    }
    const box = node.getBoundingClientRect();
    const row = rowAtLine(node, box.top + Math.min(READING_LINE_MAX, box.height * 0.2));
    if (row) setActive(questionAt(marks, ordinalBySeq.get(Number(row.dataset.seq)) ?? 0));
  }, [marks, ordinalBySeq, reachesTail, scrollerRef]);

  useLayoutEffect(() => {
    const node = scrollerRef.current;
    if (!node) return;
    syncActive();
    node.addEventListener("scroll", syncActive);
    const observer = typeof ResizeObserver !== "undefined" ? new ResizeObserver(syncActive) : null;
    observer?.observe(node);
    return () => {
      node.removeEventListener("scroll", syncActive);
      observer?.disconnect();
    };
  }, [scrollerRef, syncActive]);

  useLayoutEffect(() => {
    const rail = railRef.current;
    if (!rail) return;
    const reveal = () => {
      const top = active * RAIL_PITCH + RAIL_INSET;
      if (top < rail.scrollTop + RAIL_MARGIN || top > rail.scrollTop + rail.clientHeight - RAIL_MARGIN) {
        rail.scrollTop = Math.max(0, top - rail.clientHeight / 2);
      }
      setOffset(rail.scrollTop);
    };
    reveal();
    const observer = typeof ResizeObserver !== "undefined" ? new ResizeObserver(reveal) : null;
    observer?.observe(rail);
    return () => observer?.disconnect();
  }, [active, height]);

  // Only mount the visible ticks plus overscan. The menu is the keyboard
  // equivalent and exposes the question texts together, in reading order.
  const start = Math.max(0, Math.floor(offset / RAIL_PITCH) - 10);
  const end = Math.min(marks.length, start + 60);
  const hovered = preview !== undefined && marks[preview];
  function choose(mark: SessionMessageMark) {
    setOpen(false);
    menuRef.current?.focus({ preventScroll: true });
    onJump(mark.ordinal);
  }
  return <nav className="conversation-nav" aria-label="用户消息"
    style={{ "--nav-natural-height": height + "px" } as React.CSSProperties}>
    <button type="button" ref={menuRef} className="btn ghost small icon-button nav-index"
      title="提问目录" aria-label="提问目录" aria-expanded={open} aria-haspopup="menu"
      onClick={event => {
        setFilter("");
        setOpen(!open);
        // Keyboard activation keeps the current question focused. Pointer
        // activation accepts an IME query without a second click.
        if (!open && event.detail > 0) requestAnimationFrame(() => input.current?.focus({ preventScroll: true }));
      }}><Icon name="list" /></button>
    {open && <PopupMenu className="question-menu" anchorRef={menuRef} aria-label="提问目录"
      onKeyDown={event => {
        if (event.target === input.current || event.nativeEvent.isComposing || event.nativeEvent.keyCode === 229) return;
        if (event.key === "Home") {
          event.preventDefault();
          event.currentTarget.querySelector<HTMLElement>('[role="menuitem"]')?.focus();
        } else if (event.key.length === 1 && event.key !== " " && !event.ctrlKey && !event.altKey && !event.metaKey) {
          event.preventDefault();
          input.current?.focus();
          setFilter(current => current + event.key);
        }
      }}
      onDismiss={() => setOpen(false)}>
      <div className="question-filter">
        <div className="board-search">
          <Icon name="search" />
          <input type="search" className="ws-search" ref={input} aria-label="筛选提问" placeholder="筛选提问或编号…"
            value={filter} onChange={event => setFilter(event.target.value)}
            onKeyDown={event => {
              if (event.nativeEvent.isComposing || event.nativeEvent.keyCode === 229 || ["Home", "End"].includes(event.key)) {
                event.stopPropagation();
              } else if (submitsOnEnter(event) && results.length) {
                event.preventDefault();
                choose(results[0]);
              }
            }} />
          <span className="small muted" role="status">{results.length}/{marks.length}</span>
        </div>
      </div>
      {!results.length && <div className="question-no-match small muted">没有匹配的提问</div>}
      {results.map(mark => <PopupMenuItem key={mark.ordinal} role="menuitem"
        selected={mark === marks[active]} aria-current={mark === marks[active] ? "location" : undefined}
        onClick={() => choose(mark)}>
        <span className="question-index">#{mark.ordinal}</span>
        <span className="popup-menu-label" title={labelOf(mark)}>{labelOf(mark)}</span>
      </PopupMenuItem>)}
    </PopupMenu>}
    <div ref={railRef} className="nav-scroll"
      onScroll={event => { setOffset(event.currentTarget.scrollTop); setPreview(undefined); }}
      onMouseLeave={() => setPreview(undefined)}>
      <div className="nav-marks">
        {marks.slice(start, end).map((mark, i) => {
          const index = start + i;
          const classes = ["nav-tick"];
          if (!loaded.has(mark.ordinal)) classes.push("is-unloaded");
          if (index === active) classes.push("is-active");
          if (mark.ordinal === busyMark) classes.push("is-busy");
          return <div key={mark.ordinal} className="nav-mark" style={{ top: index * RAIL_PITCH + RAIL_INSET }}>
            <button type="button" tabIndex={-1} className={classes.join(" ")} aria-label={labelOf(mark)}
              aria-current={index === active || undefined} aria-busy={mark.ordinal === busyMark || undefined}
              onMouseMove={() => setPreview(index)}
              onClick={() => { setPreview(undefined); onJump(mark.ordinal); }} />
          </div>;
        })}
      </div>
    </div>
    {!open && hovered && <div className="question-preview" aria-hidden="true"
      style={{ top: preview * RAIL_PITCH + RAIL_INSET - offset }}>
      <span className="question-index">#{hovered.ordinal}</span><span>{labelOf(hovered)}</span>
    </div>}
  </nav>;
}

// The composer and side panel can both resize the reading area. The former
// changes the bottom edge, the latter can reflow every message above the reader.
export function useConversationResize(
  scroller: RefObject<HTMLDivElement | null>, following: RefObject<boolean>, ready: boolean,
) {
  useLayoutEffect(() => {
    const node = scroller.current;
    if (!ready || !node || typeof ResizeObserver === "undefined") return;
    let width = node.clientWidth, height = node.clientHeight;
    // WebKit and Chromium can deliver a clamped scroll before ResizeObserver.
    // Use the last intent recorded at the old size, not the post-reflow gap.
    let pinned = following.current;
    let anchor: { row: HTMLElement; offset: number } | undefined;
    const remember = () => {
      if (width !== node.clientWidth || height !== node.clientHeight) return;
      pinned = following.current;
      const top = node.getBoundingClientRect().top;
      const row = !pinned && rowAtLine(node, top + 1);
      anchor = row ? { row, offset: row.getBoundingClientRect().top - top } : undefined;
    };
    remember();
    const observer = new ResizeObserver(() => {
      if (!node.clientHeight || !node.clientWidth || (height === node.clientHeight && width === node.clientWidth)) return;
      if (pinned) node.scrollTop = node.scrollHeight;
      else if (width !== node.clientWidth && anchor && node.contains(anchor.row)) {
        node.scrollTop += anchor.row.getBoundingClientRect().top - node.getBoundingClientRect().top - anchor.offset;
      }
      height = node.clientHeight;
      width = node.clientWidth;
      remember();
    });
    observer.observe(node);
    node.addEventListener("scroll", remember);
    return () => { observer.disconnect(); node.removeEventListener("scroll", remember); };
  }, [scroller, following, ready]);
}
