import type { Terminal } from "@xterm/xterm";

// xterm uses SGR (cell or pixel) or legacy binary mouse reports. Wheel
// directions are 64/65 plus Shift, Alt and Ctrl bits. Arrow keys produced by
// the alternate-screen fallback must stay subject to keyboard ownership.
export function isTerminalWheel(data: string, binary = false): boolean {
  let button: number;
  if (binary) {
    if (!/^\x1b\[M[\x20-\xff][\x21-\xff]{2}$/.test(data)) return false;
    button = data.charCodeAt(3) - 32;
  } else {
    const report = /^\x1b\[<(\d{2});\d{1,5};\d{1,5}M$/.exec(data);
    if (!report) return false;
    button = Number(report[1]);
  }
  const direction = button & ~(4 | 8 | 16);
  return direction === 64 || direction === 65;
}

export function connectTerminalInput(term: Terminal, send: (data: string, binary?: boolean) => void): () => void {
  // xterm handles scrollback, mouse reporting and alternate-screen fallback.
  const input = term.onData(data => send(data));
  // Legacy mouse encodings can contain bytes that must not be UTF-8 encoded.
  const binaryInput = term.onBinary(data => send(data, true));
  return () => { input.dispose(); binaryInput.dispose(); };
}
