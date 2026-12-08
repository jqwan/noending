import { useEffect, useRef, useState } from "react";
import { api } from "../../api";
import Notice from "../../components/Notice";
import ExternalMailboxAccess from "../sessions/ExternalMailboxAccess";

type Status = Awaited<ReturnType<typeof api.codexLaunchStatus>>;

export default function CodexLaunchSettings() {
  const [status, setStatus] = useState<Status>();
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const saving = useRef(false);
  const revision = useRef(0);

  useEffect(() => {
    const refresh = () => {
      if (saving.current) return;
      const request = ++revision.current;
      void api.codexLaunchStatus().then(value => {
        if (request !== revision.current) return;
        setStatus(value);
        setError("");
      }).catch(err => {
        if (request === revision.current) setError(String(err));
      });
    };
    refresh();
    window.addEventListener("focus", refresh);
    return () => {
      revision.current += 1;
      window.removeEventListener("focus", refresh);
    };
  }, []);

  const change = async (enabled: boolean) => {
    saving.current = true;
    const request = ++revision.current;
    setBusy(true);
    setError("");
    try {
      const value = await api.setCodexLaunchEnabled(enabled);
      if (request === revision.current) setStatus(value);
    } catch (err) {
      if (request === revision.current) setError(String(err));
    } finally {
      saving.current = false;
      if (request === revision.current) setBusy(false);
    }
  };

  return <section className="ui-section" aria-labelledby="codex-connector-settings-title">
    <div className="settings-section-header">
      <div>
        <h3 id="codex-connector-settings-title">Codex 连接器发信授权</h3>
        <p className="muted small">从会话的「在桌面应用中继续」启动 ChatGPT，原生会话可以自动获得发信权限。</p>
      </div>
      <ExternalMailboxAccess />
    </div>
    {status?.supported === false
      ? <p className="muted small">当前系统使用手动授权。</p>
      : <label className="remote-settings-line">
        <input type="checkbox" checked={status?.enabled ?? false} disabled={!status || busy}
          onChange={event => { void change(event.currentTarget.checked); }} />
        启用 Codex 桌面自动发信
      </label>}
    {status?.enabled && <p className="muted small">{status.connected
      ? "连接器已登记。"
      : "从 NoEnding 启动 ChatGPT 后，连接器会在首次发信时登记。"}
    </p>}
    {error && <Notice role="alert">{error}</Notice>}
  </section>;
}
