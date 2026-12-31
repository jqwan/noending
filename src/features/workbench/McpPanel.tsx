import { invoke } from "@tauri-apps/api/core";
import { useEffect, useLayoutEffect, useRef, useState } from "react";

export type McpPanelProps = {
  panelId: string;
  appId: string;
  active: boolean;
  target?: string;
  onTarget: (target: string) => void;
  onCite: (text: string) => void;
};

type Params = Record<string, unknown>;
type Result = { isError?: boolean; content?: { type: string; text?: string }[] };
type Connection = { session: string; html: string; live: boolean; input?: Params; seed?: Result };
const request = <T,>(args: Params) => invoke<T>("panel_mcp", { request: args });
const home = "00000000000000000000";
const validId = (id: unknown): id is string => typeof id === "string" && /^[a-z0-9]{20}$/.test(id);

// Use only embedded resources and local fallback fonts. Never grant the
// app the desktop origin, network, navigation, popups or Tauri capabilities.
const policy = "default-src 'none'; script-src 'unsafe-inline' blob:; style-src 'unsafe-inline'; " +
  "font-src data:; img-src data: blob:; worker-src blob:; connect-src 'none'; base-uri 'none'; form-action 'none'";
const documentStart = `<!doctype html><meta charset="utf-8"><meta http-equiv="Content-Security-Policy" content="${policy}">`;

function hostContext(frame: HTMLIFrameElement) {
  return {
    displayMode: "fullscreen", availableDisplayModes: ["fullscreen"],
    theme: getComputedStyle(document.documentElement).colorScheme === "dark" ? "dark" : "light",
    locale: navigator.language, platform: "desktop",
    containerDimensions: { width: frame.clientWidth, height: frame.clientHeight },
  };
}

function liveRequest(args: Params) {
  if (typeof args.request !== "string" || args.request.length > 8500000) throw Error();
  const input = JSON.parse(args.request);
  if (!validId(input?.board)) throw Error();
  return input as { board: string; action: string };
}

function attach(frame: HTMLIFrameElement, connection: Connection, current: () => McpPanelProps,
                ready: () => void, fail: (why: string) => void) {
  const { panelId } = current();
  const scope = { panel_id: panelId, session: connection.session };
  let closed = false, initialized = false, started = false, disconnected = false;
  let board = "", pending = "", navigation = 0;
  const post = (payload: Params) => {
    if (!closed) frame.contentWindow?.postMessage({ jsonrpc: "2.0", ...payload }, "*");
  };
  const resize = () => {
    if (started && frame.clientWidth && frame.clientHeight) {
      post({ method: "ui/notifications/host-context-changed", params: hostContext(frame) });
    }
  };
  const observer = new ResizeObserver(resize);
  observer.observe(frame);
  const timeout = window.setTimeout(() => fail("应用未完成 MCP Apps 握手"), 20000);

  async function call(params: Params) {
    if (disconnected) throw Error();
    const { name, arguments: args = {} } = params;
    if (typeof name !== "string" || !args || typeof args !== "object" || Array.isArray(args)) throw Error();
    if (connection.live && name !== "board_sync") throw Error();
    const sync = connection.live ? liveRequest(args as Params) : undefined;
    const switching = sync && (sync.action === "init" || (sync.board === home && sync.action === "gallery"));
    if (switching) pending = "";
    const turn = switching ? ++navigation : navigation;
    const reply = await request<Result>({ ...scope, op: "call", name, arguments: args }).catch(() => {
      disconnected = true;
      pending = "";
      if (!closed) fail(connection.live ? "连接中断。如有未保存的修改，请先导出画布再重新连接。" : "应用已断开，请检查服务和授权。");
      throw Error();
    });
    if (closed || disconnected || !sync || reply.isError || turn !== navigation) return reply;
    if (switching || sync.action === "ref") {
      const data = JSON.parse(reply.content?.[0]?.text ?? "{}");
      if (switching) {
        board = sync.board === home || data.unavailable ? "" : sync.board;
        current().onTarget(board);
      }
      if (sync.action === "ref" && board === sync.board && validId(data.ref) && current().active) {
        pending = `Excalidraw Live · ${board} · ${data.ref}`;
      }
    }
    return reply;
  }

  async function receive(event: MessageEvent) {
    const msg = event.data;
    if (closed || event.source !== frame.contentWindow || event.origin !== "null" ||
        msg?.jsonrpc !== "2.0" || typeof msg.method !== "string") return;
    const { method, id, params = {} } = msg;
    if (method === "ui/notifications/initialized" && initialized && !started) {
      started = true;
      window.clearTimeout(timeout);
      post({ method: "ui/notifications/tool-input", params: { arguments: connection.input ?? {} } });
      if (connection.seed) post({ method: "ui/notifications/tool-result", params: connection.seed });
      ready();
      resize();
      return;
    }
    if (typeof id !== "string" && typeof id !== "number") return;
    try {
      if (method === "ui/initialize" && !initialized) {
        initialized = true;
        post({ id, result: {
          protocolVersion: "2025-11-21", hostInfo: { name: "NoEnding", version: "0.1.0" },
          hostCapabilities: { serverTools: {}, ...(connection.live ? { updateModelContext: { text: {} } } : {}) },
          hostContext: hostContext(frame),
        } });
      } else if (started && method === "tools/call") {
        post({ id, result: await call(params) });
      } else if (started && method === "ui/update-model-context" && pending &&
          current().active && params.content?.length === 1 &&
          params.content[0]?.type === "text" && params.content[0].text === pending) {
        // Only a server-issued reference from this view can reach the composer.
        const citation = pending;
        pending = "";
        current().onCite(citation);
        post({ id, result: {} });
      } else if (started && method === "ui/request-display-mode") {
        post({ id, result: { mode: "fullscreen" } });
      } else if (method === "ping") {
        post({ id, result: {} });
      } else {
        post({ id, error: { code: -32601, message: "Unsupported panel request" } });
      }
    } catch {
      post({ id, error: { code: -32602, message: "Panel request rejected" } });
    }
  }

  window.addEventListener("message", receive);
  frame.srcdoc = documentStart + connection.html;
  return () => {
    closed = true;
    window.clearTimeout(timeout);
    observer.disconnect();
    window.removeEventListener("message", receive);
    frame.removeAttribute("srcdoc");
  };
}

export default function McpPanel(props: McpPanelProps) {
  const frame = useRef<HTMLIFrameElement>(null);
  const latest = useRef(props);
  useLayoutEffect(() => { latest.current = props; });
  const [attempt, retry] = useState(0);
  const [error, setError] = useState("");
  const [loading, setLoading] = useState(true);
  const { panelId, appId, active } = props;
  useEffect(() => {
    let disposed = false, connected = false;
    let detach: (() => void) | undefined;
    let session: string | undefined;
    function close(key: string) {
      void request({ op: "close", session: key, panel_id: panelId }).catch(() => {});
    }
    function dispose() {
      if (disposed) return;
      disposed = true;
      window.removeEventListener("pagehide", dispose);
      detach?.();
      if (session) close(session);
    }
    function fail(reason: string) {
      if (disposed) return;
      setError(reason);
      latest.current.onTarget("");
      // A Live view can still export unsynced work after the process exits.
      if (!connected) dispose();
    }
    setLoading(true);
    setError("");
    window.addEventListener("pagehide", dispose);
    // Defer until after StrictMode's mount/cleanup probe.
    void Promise.resolve().then(async () => {
      if (disposed) return;
      const result = await request<Connection>({
        op: "open", app_id: appId, panel_id: panelId, target: latest.current.target ?? "",
      });
      if (disposed || !frame.current) return close(result.session);
      session = result.session;
      detach = attach(frame.current, result, () => latest.current, () => { connected = true; setLoading(false); }, fail);
    }).catch(reason => fail(typeof reason === "string" ? reason : "无法打开 MCP 应用"));
    return dispose;
  }, [panelId, appId, attempt]);

  return <div hidden={!active} style={{ display: active ? "flex" : "none", flexDirection: "column", height: "100%", width: "100%", minHeight: 0 }}>
    {error && <div role="alert" style={{ padding: "var(--space-sm)", overflowWrap: "anywhere" }}>
      {error} <button className="btn small" type="button" onClick={() => retry(n => n + 1)}>重新连接</button>
    </div>}
    {loading && !error && <span className="detail-empty" role="status">正在打开 MCP 应用…</span>}
    <iframe ref={frame} title="MCP 应用" sandbox="allow-scripts allow-downloads" referrerPolicy="no-referrer"
      style={{ display: "block", border: 0, width: "100%", flex: 1, minHeight: 0, visibility: loading ? "hidden" : "visible" }} />
  </div>;
}
