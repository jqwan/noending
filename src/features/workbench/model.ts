import { invoke } from "@tauri-apps/api/core";
import { useCallback, useEffect, useRef, useState } from "react";
import type { IconName } from "../../components/Icon";

export type AppKind = "web" | "static" | "service" | "mcp";
export type ToolApp = {
  id: string;
  name: string;
  kind: AppKind;
  directory?: string;
  start?: string[];
  url?: string;
  project_id?: string;
  trusted?: boolean;
};
export type Tab = {
  id: string;
  kind: "web" | "app" | "terminal";
  title: string;
  url?: string;
  app_id?: string;
  pinned?: boolean;
  order?: number;
};
export type Snapshot = { id?: string; panels: Tab[]; apps: ToolApp[]; revision: number };
export type Command = {
  op: "app_update" | "app_register" | "app_remove" | "app_trust" | "panel_open" | "panel_close" | "panel_update";
  copy?: boolean;
  app?: Partial<ToolApp>;
  panel?: Partial<Tab>;
  id?: string;
  revision?: number;
  trusted?: boolean;
};
export type Write = (command: Command) => Promise<Snapshot>;
export const appNames = { web: "网页", static: "静态目录", service: "本地服务", mcp: "MCP App" };
export const appIcons: Record<AppKind, IconName> = { web: "globe", static: "folder", service: "bolt", mcp: "puzzle" };
export const stringList = (v: unknown): v is string[] => Array.isArray(v) && v.every((x) => typeof x === "string");
export { webAddress } from "./webAddress";

export function runtime(op: "open" | "release" | "logs" | "stop", app_id: string, panel_id?: string) {
  return invoke<{ url?: string; text?: string }>("panel_runtime", { request: { op, app_id, panel_id } });
}

export function useWorkspace(sessionId: string, visible: boolean) {
  const [state, setState] = useState<Snapshot>();
  const [error, setError] = useState("");
  const pending = useRef(false);
  const request = useCallback(
    async (command: Command | { op: "panel_list" }) => {
      const result = await invoke<Snapshot>("workbench", { request: { ...command, session_id: sessionId } });
      if (!Array.isArray(result?.panels) || !Array.isArray(result.apps)) throw new Error("工作台响应不完整");
      setState((prev) => (prev && prev.revision >= result.revision ? prev : result));
      setError("");
      return result;
    },
    [sessionId]
  );
  const refresh = useCallback(async () => {
    if (pending.current || !sessionId) return;
    pending.current = true;
    try {
      await request({ op: "panel_list" });
    } catch (e) {
      setError(String(e));
    } finally {
      pending.current = false;
    }
  }, [sessionId, request]);
  useEffect(() => {
    if (!visible) return;
    void refresh();
    // Local MCP writes can also come from another process.
    const onFocus = () => {
      if (!document.hidden) void refresh();
    };
    const timer = window.setInterval(onFocus, 4000);
    window.addEventListener("focus", onFocus);
    window.addEventListener("noending:sync", onFocus);
    return () => {
      clearInterval(timer);
      window.removeEventListener("focus", onFocus);
      window.removeEventListener("noending:sync", onFocus);
    };
  }, [visible, refresh]);
  return { state, error, refresh, write: request };
}
