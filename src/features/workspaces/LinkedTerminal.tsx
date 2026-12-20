import { useLayoutEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { Terminal } from "@xterm/xterm";
import { Unicode11Addon } from "@xterm/addon-unicode11";
import "@xterm/xterm/css/xterm.css";
import { api as local } from "../../api";
import type { TerminalNotifications } from "../../types";
import { MobileError, type MobileApi, type Session } from "../../mobile/contracts";
import { copyToClipboard } from "../../components/common";
import Notice from "../../components/Notice";
import { showToast } from "../../components/Toast";
import TerminalManagementControl from "../sessions/TerminalManagementControl";
import { terminalOptions, createTerminalRenderer } from "../sessions/terminalPresentation";
import { connectTerminalKeyboard, isMacTerminal } from "../sessions/terminalKeyboard";
import { connectWindowsClipboard, isWindowsTerminal } from "../sessions/terminalWindows";
import { observeTerminalTheme } from "../sessions/terminalTheme";
import { isTerminalReply } from "../sessions/useMailbox";
import { connectTerminalLinks } from "../sessions/terminalLinks";
import { connectTerminalInput } from "../sessions/terminalInput";
import "../sessions/sessions.css";
import "./LinkedTerminal.css";

type Frame = TerminalNotifications & {
  live: boolean; output_offset: number; scrollback: string; rows: number; cols: number;
};
type Props = {
  api: MobileApi;
  session?: Session;
  terminalId?: string;
  onBound?: (sessionId: string) => void;
  actions?: HTMLElement | null;
  onManaged?: (managed: boolean) => void;
  online: boolean;
  onError: (e: unknown) => void;
};

export default function LinkedTerminal(props: Props) {
  // Never retain a renderer or a write queue across devices or grants.
  return <Mirror key={JSON.stringify([props.api.workspaceKey, props.session?.id, props.terminalId])} {...props} />;
}

const path = (id: string) => "/terminals/" + encodeURIComponent(id);
const delta = (s: Frame) => path(s.terminal_id) + "?offset=" + s.output_offset + "&identity=" + s.identity_revision;

function Mirror(props: Props) {
  const { api, session, terminalId, online, actions } = props;
  const host = useRef<HTMLDivElement>(null);
  const latest = useRef(props);
  latest.current = props;
  const [frame, setFrame] = useState<Frame>();
  const [error, setError] = useState("");
  const [restart, setRestart] = useState(0);
  const refresh = useRef<() => void>();
  const current = useRef<Frame>();
  const ready = useRef(false);
  const generation = useRef(0);
  const request = api.terminalRequest;

  useLayoutEffect(() => {
    if (!host.current) return;
    const container = host.current;
    const mac = isMacTerminal();
    const windows = isWindowsTerminal();
    const term = new Terminal({ ...terminalOptions(mac), disableStdin: true, allowProposedApi: true,
      ...(windows && { fontFamily: "Consolas, 'Courier New', monospace", fontSize: 14, cursorBlink: false }) });
    // The remote desktop owns the PTY size. Keep its grid and never resize
    // another person's terminal or respond to query bytes in the replay.
    const stopTheme = observeTerminalTheme(term, () => {}, windows);
    term.open(container);
    if (windows) {
      term.loadAddon(new Unicode11Addon());
      term.unicode.activeVersion = "11";
    }
    const renderer = createTerminalRenderer(term);
    term.textarea?.setAttribute("aria-label", "终端输入");
    term.textarea?.setAttribute("aria-description", "F6 返回页面操作");
    let active = true;
    const writable = () => active && ready.current && latest.current.online && !document.hidden &&
      !!current.current?.live && !current.current.managed && !current.current.writing;
    const keyboard = windows ? connectWindowsClipboard(term, {
      read: local.readClipboardForTerminal, copy: local.writeClipboardForTerminal, live: writable,
    }) : connectTerminalKeyboard(term, {
      mac, writable, readClipboard: local.readClipboardForTerminal, copy: copyToClipboard,
    });

    // Keep deliberate key sequences ordered, and coalesce bursts while a
    // request is in flight. Never retry or replay uncertain PTY input.
    type Pending = { data: string; binary: boolean; state: Frame; generation: number };
    const queue: Pending[] = [];
    let sending = false;
    const pump = async () => {
      if (sending || !active) return;
      sending = true;
      try {
        while (queue.length) {
          const { data, binary, state, generation: epoch } = queue.shift()!;
          if (!writable() || epoch !== generation.current || !request || state.input_revision !== current.current?.input_revision ||
              state.identity_revision !== current.current.identity_revision) {
            queue.length = 0;
            break;
          }
          await request(path(state.terminal_id) + "/input", {
            identity_revision: state.identity_revision, input_revision: state.input_revision, data, binary,
          });
          if (active) refresh.current?.();
        }
      } catch (e) {
        queue.length = 0;
        if (active) {
          ready.current = false;
          showToast("输入结果未确认，请核对终端后再继续。");
          latest.current.onError(e);
          refresh.current?.();
        }
      } finally { sending = false; }
    };
    const stopLinks = connectTerminalLinks(term, mac, local.openRemoteUrl);
    const input = connectTerminalInput(term, (data, binary = false) => {
      const state = current.current;
      if (!data || !state || !writable() || isTerminalReply(data)) return;
      if (new TextEncoder().encode(JSON.stringify(data)).length > 16384 || queue.length >= 128) {
        showToast("输入过长或终端繁忙，请稍后分段输入。");
        return;
      }
      const last = queue[queue.length - 1];
      if (last && last.generation === generation.current && last.state.input_revision === state.input_revision &&
          last.binary === binary && last.data.length + data.length <= 1024 && !/[\r\n]/.test(data + last.data)) {
        last.data += data;
      } else queue.push({ data, binary, state, generation: generation.current });
      void pump();
    });

    let readPending = false;
    let again = false;
    let timer: number | undefined;
    let bound: string | undefined;
    function pause() {
      generation.current++;
      ready.current = false;
      term.options.disableStdin = true;
      queue.length = 0;
      window.clearTimeout(timer);
    }
    const read = async () => {
      window.clearTimeout(timer);
      if (!active || !latest.current.online || document.hidden || !request) return;
      if (readPending) { again = true; return; }
      const token = generation.current;
      readPending = true;
      const valid = () => active && generation.current === token && latest.current.online;
      let delay = 500;
      try {
        const prev = current.current;
        const target = prev ? delta(prev) : terminalId ? path(terminalId) : "/sessions/" + encodeURIComponent(session!.id) + "/terminal";
        let next: Frame;
        try { next = await request<Frame>(target); }
        catch (e) {
          if (!valid() || !terminalId || prev?.session_id || !(e instanceof MobileError) || e.code !== "terminal_changed") throw e;
          // A newly launched tool can bind to its first session at any time.
          next = await request<Frame>(path(terminalId));
        }
        if (!valid()) return;
        if (!next.terminal_id || (session && session.id !== next.session_id) ||
            (terminalId && next.terminal_id !== terminalId) || (prev && next.terminal_id !== prev.terminal_id) ||
            !Number.isSafeInteger(next.output_offset) || !Number.isInteger(next.rows) || !Number.isInteger(next.cols) ||
            next.cols <= 0 || next.rows <= 0 || next.cols > 2000 || next.rows > 1000 || next.cols * next.rows > 250000)
          throw new Error("终端身份或尺寸无效。");
        const bytes = Uint8Array.from(atob(next.scrollback), c => c.charCodeAt(0));
        const reset = prev && (prev.output_offset !== next.output_offset - bytes.length || prev.identity_revision !== next.identity_revision);
        if (reset) { queue.length = 0; ready.current = false; term.reset(); }
        if (term.cols !== next.cols || term.rows !== next.rows) term.resize(next.cols, next.rows);
        if (bytes.length) await new Promise<void>(done => term.write(bytes, done));
        if (!valid()) { current.current = undefined; term.reset(); return; }
        setError("");
        current.current = next;
        ready.current = true;
        term.options.disableStdin = !writable();
        if (term.textarea) term.textarea.readOnly = !writable();
        if (!prev || prev.managed !== next.managed || prev.live !== next.live) {
          latest.current.onManaged?.(next.live && next.managed);
          if (writable()) term.focus();
        }
        if (!prev || prev.input_revision !== next.input_revision || prev.writing !== next.writing ||
            prev.live !== next.live || prev.waiting !== next.waiting || prev.identity_revision !== next.identity_revision)
          setFrame(next);
        if (terminalId && next.session_id && bound !== next.session_id) {
          bound = next.session_id;
          latest.current.onBound?.(next.session_id);
        }
        delay = !next.live ? -1 : bytes.length ? 90 : 400;
      } catch (e) {
        if (!valid()) return;
        ready.current = false;
        term.options.disableStdin = true;
        queue.length = 0;
        setError(e instanceof Error ? e.message : "无法读取终端。");
        if (e instanceof MobileError && (e.status === 401 || e.status === 403)) {
          term.reset();
          current.current = undefined;
          setFrame(undefined);
        }
        latest.current.onError(e);
        delay = e instanceof MobileError && e.status === 0 ? 2000 : -1;
      } finally {
        readPending = false;
        if (active && latest.current.online && !document.hidden && (again || delay >= 0)) {
          timer = window.setTimeout(read, again ? 0 : delay);
        }
        again = false;
      }
    };
    const visibility = () => {
      if (!latest.current.online || document.hidden) pause();
      else void read();
    };
    refresh.current = visibility;
    document.addEventListener("visibilitychange", visibility);
    return () => {
      active = false;
      pause();
      document.removeEventListener("visibilitychange", visibility);
      refresh.current = undefined;
      current.current = undefined;
      input(); keyboard(); stopLinks(); renderer.dispose(); stopTheme(); term.dispose();
      container.replaceChildren();
    };
  }, [restart]);
  useLayoutEffect(() => { refresh.current?.(); }, [online, restart]);

  if (!request) return <Notice>当前工作区不支持终端控制。</Notice>;
  const management = frame?.live && <TerminalManagementControl notification={frame}
    disabled={!online || !!error} apply={() => refresh.current?.()}
    client={{
      terminalNotifications: () => request<Frame>(delta(current.current!)),
      terminalSetManaged: async (id, revision, managed, draft) => {
        await request(path(id) + "/managed", {
          identity_revision: revision, input_revision: frame.input_revision, managed, draft_revision: draft,
        });
        return { ...frame, managed };
      },
    }} />;
  return <div className="linked-terminal">
    {management && (actions ? createPortal(management, actions) : <div className="linked-terminal-actions">{management}</div>)}
    {error && <Notice>{error} <button className="btn small" disabled={!online} onClick={() => { setFrame(undefined); setRestart(n => n + 1); }}>重新连接</button></Notice>}
    {!error && frame && !frame.live && <Notice tone="info">该终端已退出。</Notice>}
    <div className="linked-terminal-screen">
      <div className={`terminal-host${isMacTerminal() ? " terminal-mac" : ""}`} ref={host} />
    </div>
  </div>;
}
