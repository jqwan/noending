import { useEffect, useRef, useState } from "react";
import { api } from "../../api";
import Notice from "../../components/Notice";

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

  if (status?.supported === false) return null;

  return <section className="ui-section" aria-labelledby="codex-session-access-title">
    <div>
      <h3 id="codex-session-access-title">Codex 桌面会话授权</h3>
      <p className="muted small">通过 NoEnding 的「在桌面应用中继续」启动 ChatGPT。授权后，NoEnding 会核验每次调用来自哪条 Codex 会话，目前用于信箱和会话身份查询。</p>
    </div>
    <label className="remote-settings-line">
      <input type="checkbox" checked={status?.enabled ?? false} disabled={!status || busy}
        onChange={event => { void change(event.currentTarget.checked); }} />
      启用 Codex 桌面会话授权
    </label>
    {status?.enabled && <p className="muted small">{status.connected
      ? "已有 Codex 连接器登记。"
      : "连接器会在首次使用 NoEnding 功能时登记。"}
    </p>}
    {error && <Notice role="alert">{error}</Notice>}
  </section>;
}
