import { useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { Terminal } from "@xterm/xterm";
import { FitAddon } from "@xterm/addon-fit";
import { Unicode11Addon } from "@xterm/addon-unicode11";
import { api } from "../../api";
import Notice from "../../components/Notice";
import { copyToClipboard } from "../../components/common";
import { connectTerminalInput } from "../sessions/terminalInput";
import { connectTerminalKeyboard, isMacTerminal } from "../sessions/terminalKeyboard";
import { terminalOptions } from "../sessions/terminalPresentation";
import { observeTerminalTheme, readTerminalTheme } from "../sessions/terminalTheme";
import { connectWindowsClipboard, isWindowsTerminal } from "../sessions/terminalWindows";
import "@xterm/xterm/css/xterm.css";
import "./PanelTerminal.css";

type Props = { panelId: string; cwd: string; active: boolean; onCite?: (text:string) => void };
type Output = { data: string; exit: number | null; offset: number };
type Connection = { lease: string; replay: number };

// Keep the shell independent of agent terminals and their input ownership.
// Switching tabs only suspends rendering. Never focus a newly opened PTY.
export default function PanelTerminal(props: Props) {
  return <Shell key={JSON.stringify([props.panelId, props.cwd])} {...props} />;
}

function Shell({ panelId, cwd, active, onCite }: Props) {
  const selected = useRef<() => string>(() => "");
  const [canCite, setCanCite] = useState(false);
  const host = useRef<HTMLDivElement>(null);
  const visible = useRef(active);
  const refresh = useRef<() => void>();
  const [started, setStarted] = useState(active);
  const [attempt, setAttempt] = useState(0);
  const [message, setMessage] = useState<{ text: string; failed: boolean }>();

  useEffect(() => {
    visible.current = active;
    if (active) {
      setStarted(true);
      refresh.current?.();
    }
  }, [active]);

  useEffect(() => {
    if (!started || !host.current || !cwd.trim()) return;
    const container = host.current;
    let disposed = false;
    let ended = false;
    let lease: string | undefined;
    let timer: number | undefined;
    let frame: number | undefined;
    let reading = false;
    let offset = 0;
    let replay = 0;
    let sequence = Promise.resolve();
    let dimensions = "";
    const term = new Terminal({
      ...terminalOptions(isMacTerminal()), theme: readTerminalTheme(), allowProposedApi: true,
    });
    const fit = new FitAddon();
    term.loadAddon(fit);
    term.loadAddon(new Unicode11Addon());
    term.unicode.activeVersion = "11";
    term.open(container);
    selected.current = () => term.getSelection();
    term.onSelectionChange?.(() => setCanCite(term.hasSelection()));
    term.textarea?.setAttribute("aria-label", "独立终端输入");
    const request = <T,>(op: string, params = {}) => invoke<T>("panel_runtime", {
      request: { op, panel_id: panelId, lease, ...params },
    });
    const release = () => {
      if (!lease) return;
      void request("term_release").catch(() => {});
      lease = undefined;
    };
    const onHide = () => {
      disposed = true;
      release();
    };
    const stop = (reason: unknown, failed = true) => {
      if (disposed || ended) return;
      ended = true;
      term.options.disableStdin = true;
      setMessage({ text: String(reason), failed });
    };
    const writable = () => visible.current && !disposed && !ended && !!lease && offset >= replay;
    // Keep paste, individual keystrokes and resize in delivery order.
    const enqueue = (op: string, params: object) => {
      sequence = sequence.then(async () => {
        if (disposed || ended) return;
        await request(op, params);
        if (op === "term_write") void read();
      }).catch(stop);
    };
    const send = (data: string, binary = false) => {
      if (writable()) enqueue("term_write", { data, binary });
    };
    const stopInput = connectTerminalInput(term, send);
    const stopTheme = observeTerminalTheme(term, send);
    const stopKeyboard = isWindowsTerminal() ? connectWindowsClipboard(term, {
      read: api.readClipboardForTerminal, copy: api.writeClipboardForTerminal, live: writable,
    }) : connectTerminalKeyboard(term, {
      mac: isMacTerminal(), writable, readClipboard: api.readClipboardForTerminal, copy: copyToClipboard,
    });

    async function read() {
      if (!lease || disposed || ended || !visible.current || reading) return;
      reading = true;
      window.clearTimeout(timer);
      try {
        const result = await request<Output>("term_read", { offset });
        if (disposed) return;
        if (result.data) {
          const bytes = Uint8Array.from(atob(result.data), c => c.charCodeAt(0));
          await new Promise<void>(done => term.write(bytes, done));
        }
        if (disposed) return;
        offset = result.offset;
        if (result.exit !== null) stop("终端已退出，退出码 " + result.exit, result.exit !== 0);
        else if (visible.current) timer = window.setTimeout(read, result.data ? 12 : 80);
      } catch (e) { stop(e); }
      finally { reading = false; }
    }

    const resize = () => {
      if (frame !== undefined || !visible.current || disposed) return;
      frame = requestAnimationFrame(() => {
        frame = undefined;
        if (!visible.current || !container.clientWidth || !container.clientHeight || disposed) return;
        fit.fit();
        const size = term.cols + "x" + term.rows;
        if (lease && dimensions !== size) {
          dimensions = size;
          enqueue("term_resize", { cols: term.cols, rows: term.rows });
        }
      });
    };
    const observer = new ResizeObserver(resize);
    observer.observe(container);
    window.addEventListener("pagehide", onHide);
    refresh.current = () => { resize(); void read(); };
    // StrictMode may dispose this mount before the first microtask.
    void Promise.resolve().then(async () => {
      if (disposed) return;
      const opened = await request<Connection>("term_open", { cwd, restart: attempt > 0 });
      lease = opened.lease;
      replay = opened.replay;
      if (disposed) release();
      else refresh.current?.();
    }).catch(stop);

    return () => {
      window.removeEventListener("pagehide", onHide);
      onHide();
      refresh.current = undefined;
      window.clearTimeout(timer);
      if (frame !== undefined) cancelAnimationFrame(frame);
      observer.disconnect();
      stopKeyboard();
      stopTheme();
      stopInput();
      term.dispose();
    };
  }, [panelId, cwd, attempt, started]);

  if (!cwd.trim()) return <Notice>此会话没有可用的本机目录。</Notice>;
  return <div className="wb-terminal">
    <div ref={host} className={"terminal-host" + (isMacTerminal() ? " terminal-mac" : "")}
      data-platform={isWindowsTerminal() ? "windows" : isMacTerminal() ? "mac" : "other"} />
    {canCite && onCite && <button className="btn small wb-cite" onMouseDown={e=>e.preventDefault()}
      onClick={()=>onCite(selected.current())}>引用终端选区</button>}
    {message && <Notice tone={message.failed ? "error" : "info"}>
      {message.text} <button className="btn" onClick={() => {
        setMessage(undefined);
        setAttempt(n => n + 1);
      }}>重新启动</button>
    </Notice>}
  </div>;
}
