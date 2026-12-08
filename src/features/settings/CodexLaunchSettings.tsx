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

  return <section className="ui-section" aria-labelledby="codex-mailbox-settings-title">
    <div>
      <h3 id="codex-mailbox-settings-title">Codex 桌面信箱</h3>
      <p className="muted small">通过 NoEnding 的「在桌面应用中继续」启动 ChatGPT，Codex 可发信、查阅和标记自己的信箱。</p>
    </div>
    <label className="remote-settings-line">
      <input type="checkbox" checked={status?.enabled ?? false} disabled={!status || busy}
        onChange={event => { void change(event.currentTarget.checked); }} />
      启用 Codex 桌面信箱
    </label>
    {status?.enabled && <p className="muted small">{status.connected
      ? "连接器已登记。"
      : "连接器会在首次使用信箱时登记。"}
    </p>}
    {error && <Notice role="alert">{error}</Notice>}
  </section>;
}
