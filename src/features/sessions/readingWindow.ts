// Hold three pages around the reader, not every Markdown tree ever visited.
// The ordinal is an inclusive upper bound *before* this row. Skeleton counts
// differ from ordinals when the reader folds intermediate replies.
export const PAGE_SIZE = 60;
const MAX_ROWS = PAGE_SIZE * 3;
const MAX_TEXT = 768 * 1024;

export function readingWindow<T extends { ordinal: number; content: string }>(
  rows: T[], keep: "earlier" | "later", remaining: number, cursor: number | null,
  anchor?: number,
) {
  const result = { rows, remaining, cursor };
  if (rows.length <= PAGE_SIZE) return result;
  let size = 0;
  let count = 0;
  while (count < Math.min(rows.length, MAX_ROWS)) {
    const i = keep === "earlier" ? count : rows.length - count - 1;
    size += rows[i].content.length;
    if (size > MAX_TEXT && count >= PAGE_SIZE) break;
    count++;
  }
  if (count === rows.length) return result;
  // The user can reverse direction while a page is in flight. Never evict
  // what they can see. A subsequent page can reclaim the extra space.
  const start = keep === "later" ? rows.length - count : 0;
  const end = start + count;
  if (anchor != null && (anchor < rows[start].ordinal || anchor > rows[end - 1].ordinal)) return result;
  return {
    rows: rows.slice(start, end),
    remaining: remaining + start,
    cursor: start ? rows[start].ordinal - 1 : cursor,
  };
}
