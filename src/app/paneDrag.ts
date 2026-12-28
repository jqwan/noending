import type { PointerEvent as ReactPointerEvent } from "react";

// Native file drops belong to Tauri. Keep moves inside this webview on the
// pointer channel, without exposing session data via the system clipboard.
export function beginPaneDrag(event: ReactPointerEvent, source: number | null,
  drop: (key: number, before: boolean) => void) {
  if (event.button !== 0 || event.isPrimary === false || event.pointerType === "touch") return;
  const { pointerId, clientX, clientY } = event;
  const controller = new AbortController();
  const options = { capture: true, signal: controller.signal };
  let dragging = false;
  let last: HTMLElement | null = null;
  function clear() {
    if (last) delete last.dataset.drop;
    delete document.documentElement.dataset.movingPane;
    controller.abort();
  }
  function move(e: PointerEvent) {
    if (e.pointerId !== pointerId) return;
    if (!dragging && Math.hypot(e.clientX - clientX, e.clientY - clientY) < 6) return;
    dragging = true;
    document.documentElement.dataset.movingPane = "true";
    if (last) delete last.dataset.drop;
    last = document.elementFromPoint(e.clientX, e.clientY)?.closest<HTMLElement>("[data-chat-slot]") ?? null;
    if (!last || Number(last.dataset.chatSlot) === source) return;
    const bounds = last.getBoundingClientRect();
    last.dataset.drop = source !== null ? "swap" : e.clientX < bounds.left + bounds.width / 2 ? "before" : "after";
  }
  function end(e: PointerEvent) {
    if (e.pointerId !== pointerId) return;
    move(e);
    const target = last?.dataset.drop;
    clear();
    if (!dragging) return;
    // A completed drag must not also run the sidebar's normal click.
    const cancelClick = (click: MouseEvent) => { click.preventDefault(); click.stopPropagation(); };
    window.addEventListener("click", cancelClick, { capture: true, once: true });
    setTimeout(() => window.removeEventListener("click", cancelClick, true), 0);
    if (last && target) drop(Number(last.dataset.chatSlot), target === "before");
  }
  window.addEventListener("pointermove", move, options);
  window.addEventListener("pointerup", end, options);
  window.addEventListener("pointercancel", clear, options);
  // Focusing a title or sidebar button also blurs the previous composer.
  // Only leaving the window should abort the gesture.
  window.addEventListener("blur", clear, { signal: controller.signal });
  window.addEventListener("keydown", e => { if (e.key === "Escape") clear(); }, options);
}
