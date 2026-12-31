import { useEffect, useState, type RefObject } from "react";
import Icon from "../../components/Icon";
import { citePanelSelection } from "./references";

export function fileSelection(pane: HTMLElement) {
  const selection = window.getSelection();
  if (!selection?.rangeCount || selection.isCollapsed || !selection.anchorNode || !selection.focusNode) return "";
  const range = selection.getRangeAt(0);
  const start = range.startContainer instanceof Element ? range.startContainer : range.startContainer.parentElement;
  const body = start?.closest(".project-files-content");
  if (!body || !pane.contains(body) || body.closest("[hidden]") || !body.contains(range.endContainer)) return "";
  const path = body.closest<HTMLElement>("[data-citation]")?.dataset.citation;
  if (!path) return "";
  const line = start?.closest(".project-files-line")?.querySelector(".project-files-line-number")?.textContent;
  const text = selection.toString().trim();
  return text ? path + (line ? ":" + line : "") + "\n" + text : "";
}

export default function FileCitation({ sessionId, pane }: { sessionId: string; pane: RefObject<HTMLElement> }) {
  const [ready, setReady] = useState(false);
  useEffect(() => {
    const node = pane.current;
    if (!node) return;
    const update = () => setReady(!!fileSelection(node));
    document.addEventListener("selectionchange", update);
    return () => document.removeEventListener("selectionchange", update);
  }, [pane]);
  if (!ready) return null;
  return (
    <button
      className="btn small wb-cite"
      onMouseDown={(e) => e.preventDefault()}
      onClick={() => {
        const value = pane.current && fileSelection(pane.current);
        if (value) {
          citePanelSelection(sessionId, value);
          window.getSelection()?.removeAllRanges();
        }
      }}
    >
      <Icon name="quote" />
      引用选区
    </button>
  );
}
