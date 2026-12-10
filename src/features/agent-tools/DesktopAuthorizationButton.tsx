import { useCallback, useEffect, useRef, useState } from "react";
import { api } from "../../api";
import Icon from "../../components/Icon";
import { showToast } from "../../components/Toast";
import type { AgentTool } from "../../types";

type Status = Awaited<ReturnType<typeof api.codexLaunchStatus>>;

type Host = {
  status: () => Promise<Status>;
  setEnabled: (enabled: boolean) => Promise<Status>;
};

function desktopHost(tool: Parameters<typeof api.desktopLaunchStatus>[0]): Host {
  return {
    status: () => api.desktopLaunchStatus(tool),
    setEnabled: enabled => api.setDesktopLaunchEnabled(tool, enabled),
  };
}

const hosts: Partial<Record<AgentTool, Host>> = {
  codex: {
    status: () => api.codexLaunchStatus(),
    setEnabled: enabled => api.setCodexLaunchEnabled(enabled),
  },
  dsh: desktopHost("dsh"),
  zcode: desktopHost("zcode"),
  qoder: desktopHost("qoder"),
  antigravity: desktopHost("antigravity"),
  workbuddy: desktopHost("workbuddy"),
};

export default function DesktopAuthorizationButton({ agent }: { agent: AgentTool }) {
  const host = hosts[agent];
  return host ? <DesktopLaunchOption key={agent} host={host} workbuddy={agent === "workbuddy"} /> : null;
}

function DesktopLaunchOption({ host, workbuddy }: { host: Host; workbuddy: boolean }) {
  const [status, setStatus] = useState<Status>();
  const [readFailed, setReadFailed] = useState(false);
  const [busy, setBusy] = useState(false);
  const saving = useRef(false);
  const revision = useRef(0);

  const refresh = useCallback(() => {
    if (saving.current) return;
    const request = ++revision.current;
    void host.status().then(value => {
      if (request !== revision.current) return;
      setStatus(value);
      setReadFailed(false);
    }).catch(err => {
      if (request !== revision.current) return;
      setReadFailed(true);
      showToast(String(err));
    });
  }, [host]);

  useEffect(() => {
    refresh();
    window.addEventListener("focus", refresh);
    return () => {
      revision.current += 1;
      window.removeEventListener("focus", refresh);
    };
  }, [refresh]);

  const change = async (enabled: boolean) => {
    if (saving.current) return;
    saving.current = true;
    const request = ++revision.current;
    setBusy(true);
    try {
      const value = await host.setEnabled(enabled);
      if (request === revision.current) setStatus(value);
    } catch (err) {
      if (request === revision.current) showToast(String(err));
    } finally {
      saving.current = false;
      if (request === revision.current) setBusy(false);
    }
  };

  if (status?.supported === false || (!status && !readFailed)) return null;

  const enabled = status?.enabled ?? false;
  const title = !status ? "重试读取桌面会话授权" : enabled ? "关闭桌面会话授权" : "开启桌面会话授权";
  const hint = status?.connected ? " · 已连接"
    : enabled && workbuddy ? " · 首次需信任 noending_session_mailbox" : "";

  return <button type="button" className={`btn ghost icon-button${enabled ? " is-on" : ""}`}
    aria-label={status ? "桌面会话授权" : title} aria-pressed={status?.enabled}
    title={title + hint} disabled={busy}
    onClick={() => { if (status) void change(!enabled); else refresh(); }}>
    <Icon name={enabled ? "shieldCheck" : "shield"} />
  </button>;
}
