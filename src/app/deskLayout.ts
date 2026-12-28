// Measure the desk itself. Sidebars and OS window decorations consume different
// amounts of space on each platform. Leave room for the composer and a TUI.
export const gutter = 8;
export const minWidth = 388;
export const minHeight = 300;
export const tabHeight = 36;
export function deskLayout(count: number, width: number, height: number) {
  const fits = (n: number) => width >= n * minWidth + (n - 1) * gutter;
  const stacked = (n: number) => height >= 2 * minHeight + gutter + (count > n ? tabHeight : 0);
  if (count < 2 || (width > 0 && !fits(2))) return { columns: 1, rows: 1, capacity: 1 };
  if (count >= 4 && (width >= 2000 || (fits(4) && !stacked(4)))) return { columns: 4, rows: 1, capacity: 4 };
  if (count >= 4 && stacked(4)) return { columns: 2, rows: 2, capacity: 4 };
  if (count >= 3 && (width >= 1380 || (fits(3) && !stacked(3)))) return { columns: 3, rows: 1, capacity: 3 };
  if (count >= 3 && stacked(3)) return { columns: 2, rows: 2, capacity: 3 };
  return { columns: 2, rows: 1, capacity: 2 };
}

// Store relative boundaries rather than pixel widths. A temporary shrink must
// neither overwrite a user's proportions nor leave the last pane offscreen.
export function tracks(length: number, count: number, min: number, ratios: number[]) {
  const space = Math.max(count * min, length - (count - 1) * gutter);
  let start = 0;
  return Array.from({ length: count }, (_, i) => {
    const end = i === count - 1 ? space : Math.max(start + min,
      Math.min(space - (count - i - 1) * min, Math.round(space * ratios[i])));
    const size = end - start;
    start = end;
    return size;
  });
}
