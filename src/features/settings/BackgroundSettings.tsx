import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { api } from "../../api";
import { EVT_TERMINALS, onEvent } from "../../app/routes";
import { Modal } from "../../components/common";
import { DetailLoading } from "../../components/DetailSection";
import DialogActions from "../../components/DialogActions";
import Icon from "../../components/Icon";
import Notice from "../../components/Notice";
import { backgroundSettingsResource as resource } from "./settingsResources";

export default function BackgroundSettings({ focusRequest }: { focusRequest?: number }) {
  const card = useRef<HTMLElement>(null);
  const handled = useRef<number>();
  useLayoutEffect(() => {
    if (focusRequest === undefined || handled.current === focusRequest || !card.current) return;
    handled.current = focusRequest;
    card.current.focus({ preventScroll: true });
    card.current.scrollIntoView?.({ block: "start" });
  }, [focusRequest]);

  const status = resource.useValue("settings");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [confirming, setConfirming] = useState<"restart" | "quit" | null>(null);

  function load() {
    setError("");
    void resource.revalidate("settings").catch(reason => setError(String(reason)));
  }
  useEffect(() => {
    load();
    return onEvent(EVT_TERMINALS, load);
  }, []);

  async function update(field: "keep_running" | "start_on_login", enabled: boolean) {
    if (busy || !status) return;
    setBusy(true);
    setError("");
    try {
      if (field === "keep_running") await api.backgroundSetKeepRunning(enabled);
      else await api.backgroundSetStartOnLogin(enabled);
      resource.set("settings", { ...status, [field]: enabled });
    } catch (reason) {
      setError(String(reason));
    } finally {
      setBusy(false);
    }
  }

  const restarting = confirming === "restart";
  const blocked = !status?.ready || !!status.busy_reason || status.terminals > 0;
  function confirm() {
    if (busy || !confirming || (restarting && blocked)) return;
    setBusy(true);
    setError("");
    void (restarting ? api.backgroundRestart() : api.backgroundQuit()).catch(reason => {
      setConfirming(null);
      setError(String(reason));
      setBusy(false);
      void resource.revalidate("settings").catch(() => {});
    });
  }

  return <section ref={card} tabIndex={-1} className="ui-section background-settings" aria-labelledby="background-title">
    <header className="settings-section-header">
      <div>
        <h3 id="background-title"><Icon name="pulse" />后台运行</h3>
        {status && <>
          <p className="settings-row-hint">当前后台由{status.development ? "开发版" : "正式版"} {status.version} 启动。</p>
          <p className="settings-row-hint" role="status">
            {status.ready ? "运行中" : "正在切换"} · PID {status.pid}
            {status.build_id && <span title={status.build_id}> · 构建 {status.build_id.slice(0, 8)}</span>}
            {" · "}{status.terminals} 个运行中的内嵌终端
          </p>
        </>}
      </div>
      <div className="background-actions">
        <button type="button" className="btn ghost small icon-button" aria-label="刷新后台状态" title="刷新后台状态"
          disabled={busy} onClick={load}><Icon name="refresh" /></button>
        <button type="button" className="btn small" disabled={busy || blocked}
          aria-describedby={status?.busy_reason ? "background-busy" : undefined}
          onClick={() => setConfirming("restart")}>重启后台</button>
        <button type="button" className="btn small" disabled={busy} onClick={() => setConfirming("quit")}>
          <Icon name="power" />完全退出
        </button>
      </div>
    </header>
    {status?.busy_reason && <p id="background-busy" className="settings-row-hint">{status.busy_reason}</p>}
    {error && <Notice>{error} <button type="button" className="btn small" onClick={load}>重试</button></Notice>}
    {!status && !error && <DetailLoading>正在读取后台设置…</DetailLoading>}
    {status && <>
      <label className="settings-start-option">
        <span className="detail-list-icon"><Icon name="desktop" /></span>
        <span>关闭窗口后继续运行
          <span className="settings-row-hint" id="background-close-note">{status.keep_running
            ? "保留终端、会话授权、来信唤醒、定时指令、心跳和已开启的远程联机。"
            : "关闭窗口将结束内嵌终端，停止后台和远程联机。"}</span>
        </span>
        <input type="checkbox" aria-label="关闭窗口后继续运行" aria-describedby="background-close-note"
          checked={status.keep_running} disabled={busy}
          onChange={event => void update("keep_running", event.currentTarget.checked)} />
      </label>
      <label className="settings-start-option">
        <span className="detail-list-icon"><Icon name="bolt" /></span>
        <span>登录系统时启动后台
          {!status.login_configurable && <span className="settings-row-hint" id="background-login-note">
            请在使用常规数据目录的正式版中设置。
          </span>}
        </span>
        <input type="checkbox" aria-label="登录系统时启动后台"
          aria-describedby={status.login_configurable ? undefined : "background-login-note"}
          checked={status.start_on_login} disabled={busy || !status.login_configurable}
          onChange={event => void update("start_on_login", event.currentTarget.checked)} />
      </label>
    </>}
    {confirming && <Modal title={restarting ? "重启后台？" : "完全退出 NoEnding？"} onClose={() => !busy && setConfirming(null)}>
      {restarting
        ? <p>{status?.busy_reason || "重启期间，来信唤醒、定时指令、心跳和远程联机会暂停。后台就绪后将重新打开主窗口。"}</p>
        : <p>正在运行的内嵌终端将结束，定时指令、心跳和远程联机会暂停。外部会话下次查信或核验身份时可重新唤醒后台。</p>}
      <DialogActions>
        <button className="btn" disabled={busy} onClick={() => setConfirming(null)}>取消</button>
        <button className={restarting ? "btn primary" : "btn danger"}
          disabled={busy || (restarting && blocked)} onClick={confirm}>
          {restarting ? (busy ? "正在重启…" : "确认重启") : "确认退出"}
        </button>
      </DialogActions>
    </Modal>}
  </section>;
}
