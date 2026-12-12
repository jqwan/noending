import { useEffect, useState } from "react";
import { api } from "../../api";
import { Modal } from "../../components/common";
import { DetailLoading } from "../../components/DetailSection";
import DialogActions from "../../components/DialogActions";
import Icon from "../../components/Icon";
import Notice from "../../components/Notice";
import { backgroundSettingsResource as resource } from "./settingsResources";

export default function BackgroundSettings() {
  const status = resource.useValue("settings");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [confirming, setConfirming] = useState(false);

  function load() {
    setError("");
    void resource.revalidate("settings").catch(reason => setError(String(reason)));
  }
  useEffect(load, []);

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

  function quit() {
    setBusy(true);
    void api.backgroundQuit().catch(reason => {
      setConfirming(false);
      setError(String(reason));
      setBusy(false);
    });
  }

  return <section className="ui-section background-settings" aria-labelledby="background-title">
    <header className="settings-section-header">
      <div>
        <h3 id="background-title"><Icon name="pulse" />后台运行</h3>
        {status && <p className="settings-row-hint" title={`PID ${status.pid}`}>
          当前后台由{status.development ? "开发版" : "正式版"} {status.version} 启动。同一数据目录共用一个后台。
        </p>}
      </div>
      <button type="button" className="btn small" disabled={busy} onClick={() => setConfirming(true)}>
        <Icon name="power" />完全退出
      </button>
    </header>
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
    {confirming && <Modal title="完全退出 NoEnding？" onClose={() => !busy && setConfirming(false)}>
      <p>正在运行的内嵌终端将结束。会话授权、来信唤醒、定时指令、心跳和远程联机会暂停，直到下次启动后台。</p>
      <DialogActions>
        <button className="btn" disabled={busy} onClick={() => setConfirming(false)}>取消</button>
        <button className="btn danger" disabled={busy} onClick={quit}>确认退出</button>
      </DialogActions>
    </Modal>}
  </section>;
}
