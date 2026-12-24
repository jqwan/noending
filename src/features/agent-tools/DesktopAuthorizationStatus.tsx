import { useEffect } from "react";
import { desktopAuthorization } from "./agentToolsCache";
import type { AgentTool } from "../../types";

export default function DesktopAuthorizationStatus({ agent }: { agent: AgentTool }) {
  const status = desktopAuthorization.useValue(agent);
  useEffect(() => {
    const refresh = () => { void desktopAuthorization.refresh(agent); };
    void desktopAuthorization.revalidate(agent);
    window.addEventListener("focus", refresh);
    return () => window.removeEventListener("focus", refresh);
  }, [agent]);

  if (status === undefined) return null;
  const label = !status ? "状态未知" : !status.supported ? "暂不支持"
    : !status.enabled ? "插件已停用" : status.connected ? "已连接" : "已支持";
  const hint = !status ? "无法读取状态，切回窗口时将重试"
    : !status.supported ? "本机暂不支持此工具的桌面会话授权"
    : !status.enabled ? "可在插件包列表中启用 NoEnding 官方插件"
    : status.connected ? "已核验桌面应用，每次调用仍需核验当前会话"
    : agent === "workbuddy" ? "首次使用需在 WorkBuddy 信任 noending"
    : "首次接入请在会话页选择「在桌面应用中继续」，调用工具时自动核验身份";

  return <span className={status?.supported ? "badge accent" : "badge"} role="status" title={hint}>
    桌面会话授权 · {label}
  </span>;
}
