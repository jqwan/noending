import type { KeyboardEvent } from "react";

function visibleRows(tree: HTMLElement) {
  return [...tree.querySelectorAll<HTMLButtonElement>("button:not(:disabled)")].filter(row => !row.closest("[hidden]"));
}

export function focusFileRow(tree: HTMLElement) {
  const rows = visibleRows(tree);
  const row = rows.find(item => item.hasAttribute("aria-current")) ?? rows[0];
  row?.focus({ preventScroll: true });
  row?.scrollIntoView?.({ block: "nearest" });
}

/** Keep native disclosure buttons and list semantics. Traverse only the loaded, open branches. */
export function navigateFileTree(event: KeyboardEvent<HTMLDivElement>) {
  if (event.defaultPrevented || event.nativeEvent.isComposing || event.nativeEvent.keyCode === 229
    || event.altKey || event.metaKey || event.ctrlKey || event.shiftKey) return;
  const key = event.key;
  if (!["ArrowDown", "ArrowUp", "ArrowRight", "ArrowLeft", "Home", "End", "Enter", " "].includes(key)) return;
  const tree = event.currentTarget;
  const row = (event.target as Element).closest("button");
  if (!row) return;
  event.preventDefault();
  const expanded = row.getAttribute("aria-expanded");
  if (key === "Enter" || key === " " || (key === "ArrowRight" && expanded === "false")
    || (key === "ArrowLeft" && expanded === "true")) {
    if (!event.repeat) row.click();
    return;
  }
  let next: HTMLButtonElement | undefined | null;
  if (key === "ArrowLeft") {
    next = row.closest("li")?.parentElement?.closest("li")?.querySelector<HTMLButtonElement>(":scope > button");
  } else if (key === "ArrowRight") {
    if (expanded === "true") next = row.nextElementSibling?.querySelector<HTMLButtonElement>("button");
  } else {
    const rows = visibleRows(tree);
    const index = rows.indexOf(row);
    next = key === "Home" ? rows[0] : key === "End" ? rows[rows.length - 1]
      : rows[index + (key === "ArrowDown" ? 1 : -1)];
  }
  next?.focus({ preventScroll: true });
  next?.scrollIntoView?.({ block: "nearest" });
}
