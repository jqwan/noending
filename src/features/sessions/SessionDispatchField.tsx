import { useEffect, useState } from "react";
import { api } from "../../api";
import { Field } from "../../components/common";
import Icon from "../../components/Icon";
import type { MobileApi } from "../../mobile/contracts";
import type { SessionDispatchStatus } from "../../types";
import { useSessionTerminals } from "./useSessionTerminals";

const labels = {
  stopped: "未运行", idle: "空闲", working: "工作中", waiting: "等待输入", error: "异常", unknown: "未知",
};

// Never probe every row of the session list. A disconnected peer must not
// fall back to a local session with the same ID.
export default function SessionDispatchField({ id, remote, online = true, revision, onError }: {
  id: string; remote?: MobileApi; online?: boolean; revision?: number; onError?: (error: unknown) => void;
}) {
  const { terminals } = useSessionTerminals(!remote);
  const live = !remote && terminals.find(t => t.live && t.session_id === id);
  const signal = live ? JSON.stringify([live.terminal_id, live.activity?.revision, live.activity?.selection]) : revision;
  const [status, setStatus] = useState<SessionDispatchStatus>();
  const [refresh, setRefresh] = useState(0);
  useEffect(() => {
    let active = true;
    if (!online) { setStatus(undefined); return; }
    let timer: number | undefined;
    async function read() {
      const result = remote ? await remote.sessionDispatchStatus(id) : await api.getSessionDispatchStatus(id);
      if (!active) return;
      setStatus(result);
      if (result?.retry_after_ms) timer = window.setTimeout(() => setRefresh(n => n + 1), Math.max(5000, result.retry_after_ms));
    }
    void read().catch(error => {
      if (active) { setStatus(undefined); onError?.(error); }
    });
    return () => { active = false; window.clearTimeout(timer); };
  }, [id, remote, online, signal, refresh, onError]);

  const text = !online ? "设备未连接" : !status ? "未知"
    : [labels[status.state] ?? "未知", !status.available && status.reason].filter(Boolean).join(" · ");
  return <Field label="运行状态">
    <span className="row" style={{ gap: 6, flexWrap: "wrap" }}>
      <span>{text}</span>
      {online && status?.launch_model && <span className="muted small" title={status.state === "stopped" ? "上次使用的模型" : "最近识别的模型"}>{status.launch_model}</span>}
      <button className="btn ghost icon-button small" title="刷新运行状态" aria-label="刷新运行状态"
        disabled={!online} onClick={() => setRefresh(n => n + 1)}><Icon name="refresh" /></button>
    </span>
  </Field>;
}
