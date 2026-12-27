import { createContext, createRef, useContext, useEffect, useMemo, useState, type ReactNode, type RefObject } from "react";
import Icon from "../../components/Icon";
import { showToast } from "../../components/Toast";

export const MESSAGE_LIMIT = 16 * 1024;
export const messageBytes = (text: string) => new TextEncoder().encode(text).length;

type Writer = {
  insert: (text: string, quote: boolean) => void;
};

// Each conversation owns a handle to its mounted editor. Neither a global
// textarea lookup nor an event can send a draft into another workspace.
type DraftHandle = { editor: RefObject<Writer>; restoreFocus: boolean };
const DraftContext = createContext<DraftHandle | null>(null);

export function ChatDraftProvider({ enabled, children }: { enabled: boolean; children: ReactNode }) {
  const ref = useMemo(() => ({ editor: createRef<Writer>(), restoreFocus: false }), []);
  return <DraftContext.Provider value={enabled ? ref : null}>{children}</DraftContext.Provider>;
}

export function useChatDraft() {
  return useContext(DraftContext);
}

export function appendDraft(draft: string, text: string, quote: boolean) {
  const block = quote ? text.replace(/\r\n?/g, "\n").replace(/^/gm, "> ") + "\n\n" : text;
  const separator = !draft || draft.endsWith("\n\n") ? "" : draft.endsWith("\n") ? "\n" : "\n\n";
  const next = draft + separator + block;
  if (messageBytes(next) > MESSAGE_LIMIT) {
    showToast("内容超过 16 KiB，请缩短草稿或选择较短的片段");
    return null;
  }
  return next;
}

export function insertMessage({ editor: writer }: DraftHandle, text: string, quote: boolean) {
  if (writer.current) writer.current.insert(text, quote);
  else showToast("输入框暂不可用，请稍后再试");
}

// Present the action after selection ends; never interrupt a native text drag.
// A range spanning two authors is intentionally left to normal copy/paste.
export function QuoteSelection({ scroller }: { scroller: RefObject<HTMLDivElement> }) {
  const writer = useChatDraft();
  const [selection, setSelection] = useState<{ text: string; x: number; y: number }>();
  useEffect(() => {
    const node = scroller.current;
    if (!node || !writer) return;
    const clear = () => setSelection(undefined);
    const offer = () => {
      const selected = window.getSelection();
      if (!selected?.rangeCount || selected.isCollapsed) return clear();
      const range = selected.getRangeAt(0);
      const parent = range.commonAncestorContainer;
      const body = (parent instanceof Element ? parent : parent.parentElement)?.closest(".event .body");
      if (!body || !node.contains(body) || body.hasAttribute("aria-busy")) return clear();
      const text = selected.toString().trim();
      if (!text) return clear();
      const rect = range.getBoundingClientRect();
      const viewport = node.getBoundingClientRect();
      const x = rect.left - viewport.left + rect.width / 2;
      const top = rect.top - viewport.top;
      const y = top >= 40 ? top - 36 : Math.min(rect.bottom - viewport.top + 6, viewport.height - 36);
      setSelection({ text, x, y });
    };
    const key = (event: KeyboardEvent) => {
      if (event.key === "Escape") clear();
      else if (event.shiftKey && event.key.startsWith("Arrow")) offer();
    };
    node.addEventListener("mouseup", offer);
    node.addEventListener("scroll", clear, true);
    node.addEventListener("keyup", key);
    window.addEventListener("resize", clear);
    document.addEventListener("selectionchange", clear);
    return () => {
      node.removeEventListener("mouseup", offer);
      node.removeEventListener("scroll", clear, true);
      node.removeEventListener("keyup", key);
      window.removeEventListener("resize", clear);
      document.removeEventListener("selectionchange", clear);
    };
  }, [scroller, writer]);
  if (!selection || !writer) return null;
  return <button type="button" className="btn small selection-quote" aria-label="引用所选文字"
    style={{ left: `clamp(48px, ${selection.x}px, 100% - 48px)`, top: selection.y }}
    onMouseDown={event => event.preventDefault()} onClick={() => {
      insertMessage(writer, selection.text, true);
      setSelection(undefined);
    }}>
    <Icon name="quote" />引用
  </button>;
}
