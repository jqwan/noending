import type { ReactNode } from "react";
import type { ExtraProps } from "react-markdown";

// SQLite unicode61 folds accents on Latin characters. Replace only single
// Latin letters so the match offsets still address the original UTF-16 text.
function foldLatin(text: string) {
  return text.replace(/[\u00c0-\u024f\u1e00-\u1eff]/gu, ch => ch.normalize("NFD").replace(/\p{M}/gu, ""));
}

// Match the literal spelling first, then individual FTS terms.
export function messagePattern(query: string) {
  const folded = foldLatin(query.normalize("NFC"));
  const terms = [folded, ...(folded.match(/[\p{L}\p{N}]+/gu) ?? [])];
  const escaped = [...new Set(terms.filter(Boolean))].map(term => term.replace(/[.*+?^${}()|[\]\\]/g, "\\$&"));
  return new RegExp(escaped.join("|"), "giu");
}

function matches(text: string, pattern: RegExp) {
  const ranges: Array<[number, number]> = [];
  for (const match of foldLatin(text).matchAll(pattern)) {
    if (!match[0]) break;
    ranges.push([match.index!, match.index! + match[0].length]);
    if (ranges.length === 2000) break;
  }
  return ranges;
}

export function markedText(text: string, pattern?: RegExp) {
  if (!pattern) return text;
  const parts: ReactNode[] = [];
  let offset = 0;
  for (const [from, to] of matches(text, pattern)) {
    if (from > offset) parts.push(text.slice(offset, from));
    parts.push(<mark key={from}>{text.slice(from, to)}</mark>);
    offset = to;
  }
  return offset ? [...parts, text.slice(offset)] : text;
}

type Element = NonNullable<ExtraProps["node"]>;

// A rehype pass operates on text nodes only. Never substitute HTML into a
// transcript, or change the original path / source consumed by file and code actions.
export function markMarkdown(pattern: RegExp, compact: boolean) {
  function visit(parent: Pick<Element, "children">) {
    const children: Element["children"] = [];
    for (const node of parent.children) {
      if (node.type === "element" && (compact || node.tagName !== "code")) visit(node);
      if (node.type !== "text") { children.push(node); continue; }
      let offset = 0;
      for (const [from, to] of matches(node.value, pattern)) {
        if (from > offset) children.push({ type: "text", value: node.value.slice(offset, from) });
        children.push({ type: "element", tagName: "mark", properties: {},
          children: [{ type: "text", value: node.value.slice(from, to) }] });
        offset = to;
      }
      if (!offset) children.push(node);
      else if (offset < node.value.length) children.push({ type: "text", value: node.value.slice(offset) });
    }
    parent.children = children;
  }
  return () => visit;
}
