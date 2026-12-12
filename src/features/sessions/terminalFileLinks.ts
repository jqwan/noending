import type { IBufferCellPosition, ILink, Terminal } from "@xterm/xterm";

// Match a whole diagnostic location, including quotes when the path contains
// spaces. Requiring a location avoids linking ordinary prose and shell input.
const location = /(?:^|[\s(`\[=])(?:"([^"]+)":(\d+(?::\d+)?)|'([^']+)':(\d+(?::\d+)?)|"([^"]+:\d+(?::\d+)?)"|'([^']+:\d+(?::\d+)?)'|((?:[A-Za-z]:[\\/])?[^\s"'`():,;<>]+:\d+(?::\d+)?))(?=$|[\s:),;\]\}'"`>])/gu;

function fileLinksAt(term: Terminal, row: number, handlers: Pick<ILink, "activate" | "hover" | "leave">) {
  const buffer = term.buffer.active;
  let first = row - 1;
  let last = first;
  const maxRows = Math.ceil(4096 / term.cols) + 1;
  while (first > 0 && buffer.getLine(first)?.isWrapped) {
    if (row - first > maxRows) return [];
    first--;
  }
  while (buffer.getLine(last + 1)?.isWrapped) {
    if (last - first >= maxRows) return [];
    last++;
  }
  const starts: IBufferCellPosition[] = [];
  const ends: IBufferCellPosition[] = [];
  let text = "";
  for (let y = first; y <= last; y++) {
    const line = buffer.getLine(y);
    if (!line) break;
    const nextWide = y < last && buffer.getLine(y + 1)?.getCell(0)?.getWidth() === 2;
    for (let x = 0; x < line.length; x++) {
      const cell = line.getCell(x);
      const width = cell?.getWidth();
      if (!cell || !width) continue;
      const chars = cell.getChars();
      // A wide character that would straddle the wrap leaves one empty cell.
      if (!chars && nextWide && x === line.length - 1) continue;
      const glyph = chars || " ";
      text += glyph;
      for (let unit = 0; unit < glyph.length; unit++) {
        starts.push({ x: x + 1, y: y + 1 });
        ends.push({ x: x + width, y: y + 1 });
      }
    }
  }
  const links: ILink[] = [];
  for (const match of text.matchAll(location)) {
    const [, doublePath, doubleSuffix, singlePath, singleSuffix, doubleLocation, singleLocation, bare] = match;
    const reference = doublePath ? doublePath + ":" + doubleSuffix : singlePath ? singlePath + ":" + singleSuffix
      : doubleLocation ?? singleLocation ?? bare;
    if (reference.includes("://") || /^\d+:/.test(reference)) continue;
    const quoted = bare === undefined;
    const start = match.index + match[0].search(quoted ? /["']/ : /[^\s(`\[=]/u);
    const end = match.index + match[0].length - 1;
    const range = { start: starts[start], end: ends[end] };
    if (range.start.y <= row && range.end.y >= row) links.push({ range, text: reference, ...handlers });
  }
  return links;
}

export function connectTerminalFileLinks(term: Terminal, mac: boolean, open: (reference: string) => void) {
  const activate = (event: MouseEvent, reference: string) => {
    if (event.button !== 0 || !(mac ? event.metaKey && !event.ctrlKey : event.ctrlKey && !event.metaKey)) return;
    if (event.shiftKey || event.altKey || term.hasSelection() || term.modes.mouseTrackingMode !== "none") return;
    event.preventDefault();
    open(reference);
  };
  let previousTitle: string | null = null;
  const leave = () => {
    if (previousTitle !== null && term.element) {
      term.element.title = previousTitle;
      previousTitle = null;
    }
  };
  const hover = () => {
    if (!term.element) return;
    previousTitle ??= term.element.title;
    term.element.title = term.modes.mouseTrackingMode === "none"
      ? (mac ? "⌘ + 单击，打开文件位置" : "Ctrl + 单击，打开文件位置")
      : "终端程序正在使用鼠标，可在文件栏粘贴此位置";
  };
  const provider = term.registerLinkProvider({
    provideLinks: (row, respond) => respond(fileLinksAt(term, row, { activate, hover, leave })),
  });
  return () => { leave(); provider.dispose(); };
}
