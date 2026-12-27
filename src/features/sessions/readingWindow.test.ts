import { expect, it } from "vitest";
import { PAGE_SIZE, readingWindow } from "./readingWindow";

const skeleton = Array.from({ length: PAGE_SIZE * 80 }, (_, i) =>
  ({ ordinal: Math.floor(i / 2) * 7 + (i % 2 ? 7 : 1), content: "#" + i }));

it("bounds both directions, preserves exact skeleton counts and pages with inclusive ordinal cursors", () => {
  let rows = skeleton.slice(-PAGE_SIZE);
  for (let start = skeleton.length - 2 * PAGE_SIZE; start >= 0; start -= PAGE_SIZE) {
    const first = rows[0];
    const page = readingWindow([...skeleton.slice(start, start + PAGE_SIZE), ...rows],
      "earlier", start, start ? skeleton[start].ordinal - 1 : null, first.ordinal);
    rows = page.rows;
    expect(rows.includes(first)).toBe(true);
    expect(rows.length).toBeLessThanOrEqual(3 * PAGE_SIZE);
    expect(page.remaining).toEqual(start);
    expect(page.cursor).toEqual(start ? skeleton[start].ordinal - 1 : null);
    expect(rows[0]).toBe(skeleton[start]);
  }
  let remaining = 0;
  for (let end = 4 * PAGE_SIZE; end <= skeleton.length; end += PAGE_SIZE) {
    const last = rows[rows.length - 1];
    const page = readingWindow([...rows, ...skeleton.slice(end - PAGE_SIZE, end)],
      "later", remaining, null, last.ordinal);
    rows = page.rows;
    remaining = page.remaining;
    expect(rows.includes(last)).toBe(true);
    expect(rows[0]).toBe(skeleton[remaining]);
    expect(page.cursor).toEqual(skeleton[remaining].ordinal - 1);
    expect(rows[rows.length - 1]).toBe(skeleton[end - 1]);
  }
});

it("does not evict a visible message if the user moved while paging, or confuse a long page with an empty one", () => {
  const rows = skeleton.slice(0, PAGE_SIZE * 4);
  expect(readingWindow(rows, "later", 0, null, 1).rows).toBe(rows);
  expect(readingWindow(rows, "earlier", 0, null, rows[rows.length - 1].ordinal).rows).toBe(rows);
  const text = "一".repeat(18000);
  const big = rows.map(m => ({ ...m, content: text }));
  const page = readingWindow(big, "earlier", 0, null, big[2].ordinal);
  expect(page.rows).toHaveLength(PAGE_SIZE);
  expect(page.cursor).toBeNull();
});
