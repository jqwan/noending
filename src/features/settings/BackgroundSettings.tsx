import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { open } from "@tauri-apps/plugin-dialog";
import { api } from "../../api";
import type { BackgroundStatus } from "../../types";
import { EVT_TERMINALS, EVT_TERMINAL_ACTIVITY, onEvent } from "../../app/routes";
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
  // Keep the reviewed set fixed while terminal activity refreshes the page.
  const [upgrade, setUpgrade] = useState<string | null>(null);
  const [interrupt, setInterrupt] = useState(false);
  const [restore, setRestore] = useState(true);
  const [quitIds, setQuitIds] = useState<string[]>([]);
  const [confirming, setConfirming] = useState<BackgroundStatus | "quit" | null>(null);

  function load() {
    setError("");
    void resource.revalidate("settings").catch(reason => setError(String(reason)));
  }
  useEffect(() => {
    load();
    const off = onEvent(EVT_TERMINALS, load);
    const offActivity = onEvent(EVT_TERMINAL_ACTIVITY, load);
    return () => { off(); offActivity(); };
  }, []);

  async function update(field: "keep_running" | "start_on_login", enabled: boolean) {
    if (busy || !status) return;
    setBusy(true);
    setError("");
    try {
      if (field === "keep_running") await api.backgroundSetKeepRunning(enabled);
      else await api.backgroundSetStartOnLogin(enabled);
      resource.set("settings", { ...(resource.get("settings") ?? status), [field]: enabled });
    } catch (reason) {
      setError(String(reason));
    } finally {
      setBusy(false);
    }
  }

  async function authorize(path: string | null) {
    setBusy(true);
    setError("");
    try {
      await api.backgroundApproveUpgrade(path, interrupt);
      setUpgrade(null);
      load();
    } catch (err) {
      setUpgrade(null);
      setError(String(err));
    } finally {
      setBusy(false);
    }
  }

  const restart = confirming === "quit" ? null : confirming;
  const restartHint = status && !status.ready ? "后台正在切换，请稍后再试。" : null;
  const blocked = !status?.ready;
  function confirm() {
    if (busy || !confirming || (restart && blocked)) return;
    setBusy(true);
    setError("");
    void (restart ? api.backgroundRestart(restart.terminal_ids) : api.backgroundQuit(restore, quitIds)).catch(reason => {
      setConfirming(null);
      setError(String(reason));
      setBusy(false);
      void resource.revalidate("settings").catch(() => {});
    });
  }

  return <section ref={card} tabIndex={-1} className="ui-section background-settings" aria-labelledby="background-title">
    <header className="settings-section-header">
      <div className="background-heading">
        <h3 id="background-title"><Icon name="pulse" />后台运行</h3>
        {status && <span role="status" className={status.ready ? "badge success" : "badge warn"}>
          {status.ready ? "运行中" : "正在切换"}
        </span>}
        <button type="button" className="btn ghost small icon-button" aria-label="刷新后台状态" title="刷新后台状态"
          disabled={busy} onClick={load}><Icon name="refresh" /></button>
      </div>
      <div className="background-actions">
        <button type="button" className="btn small" disabled={busy || blocked}
          aria-describedby={restartHint ? "background-busy" : undefined}
          onClick={() => status && setConfirming(status)}>重启后台</button>
        <button type="button" className="btn ghost danger small" disabled={busy} onClick={() => { setQuitIds(status?.terminal_ids ?? []); setRestore(true); setConfirming("quit"); }}>
          <Icon name="power" />完全退出
        </button>
      </div>
    </header>
    {status && <div className="background-meta">
      <span>{status.development ? "开发版" : "正式版"} {status.version}</span>
      <span>PID {status.pid}</span>
      {status.build_id && <span title={status.build_id}>构建 <span className="mono">{status.build_id.slice(0, 8)}</span></span>}
      <span><Icon name="terminal" />{status.terminals} 个运行中的内嵌终端</span>
    </div>}
    {restartHint && <Notice id="background-busy" tone="warning" role="status">{restartHint}</Notice>}
    {status?.recovery_failures?.map(({session, error}) => <Notice key={session} tone="warning">
      会话 {session.slice(0, 8)} 恢复未完成。{error}
      <button type="button" className="btn small" disabled={busy} onClick={() => {
        setBusy(true);
        void api.backgroundRetryRecovery(session).then(load).catch(e => setError(String(e))).finally(() => setBusy(false));
      }}>重试恢复</button>
    </Notice>)}
    {error && <Notice>{error} <button type="button" className="btn small" onClick={load}>重试</button></Notice>}
    {!status && !error && <DetailLoading>正在读取后台设置…</DetailLoading>}
    {status && <div className="background-options">
      <label className="background-option">
        <span className="detail-list-icon"><Icon name="desktop" /></span>
        <span>关闭窗口后继续运行
          <span className="settings-row-hint" id="background-close-note">{status.keep_running
            ? "保留终端和会话授权。来信唤醒、定时指令和已开启的远程联机继续运行。"
            : "关闭窗口将结束内嵌终端，停止后台和远程联机。"}</span>
        </span>
        <input className="setting-switch" type="checkbox" aria-label="关闭窗口后继续运行" aria-describedby="background-close-note"
          checked={status.keep_running} disabled={busy}
          onChange={event => void update("keep_running", event.currentTarget.checked)} />
      </label>
      <label className="background-option">
        <span className="detail-list-icon"><Icon name="bolt" /></span>
        <span>登录系统时启动后台
          <span className="settings-row-hint" id="background-login-note">{status.login_configurable
            ? "自动启动后台，不打开主窗口。"
            : status.development ? "请在正式版中设置登录启动。" : "请在未指定 NOENDING_HOME 的正式版中设置。"}</span>
        </span>
        <input className="setting-switch" type="checkbox" aria-label="登录系统时启动后台"
          aria-describedby="background-login-note"
          checked={status.start_on_login} disabled={busy || !status.login_configurable}
          onChange={event => void update("start_on_login", event.currentTarget.checked)} />
      </label>
      {!status.development && <div className="background-option">
        <span className="detail-list-icon"><Icon name="shieldCheck" /></span>
        <span>会话升级授权
          <span className="settings-row-hint">{status.approved_upgrade || "仅允许内嵌会话安装你选定的本机版本。"}</span>
        </span>
        <button type="button" className="btn small" disabled={busy || blocked} onClick={async () => {
          if (status.approved_upgrade) return authorize(null);
          try {
            const path = await open({ directory: true, multiple: false, title: "选择包含 NoEnding.app 或 noending.exe 的目录" });
            if (typeof path === "string") { setInterrupt(false); setUpgrade(path); }
          } catch (err) { setError(String(err)); }
        }}>{status.approved_upgrade ? "撤销授权" : "选择构建"}</button>
      </div>}
    </div>}
    {upgrade && <Modal title="允许会话安装此构建？" onClose={() => !busy && setUpgrade(null)}>
      <p className="settings-row-hint">{upgrade}</p>
      <p>只选择你信任的本机构建。内嵌会话可用它替换当前应用并重启。文件变化后授权失效。</p>
      <label className="check"><input type="checkbox" checked={interrupt} onChange={e => setInterrupt(e.target.checked)} />允许中断其他正在工作的会话并在升级后恢复</label>
      <DialogActions>
        <button className="btn" disabled={busy} onClick={() => setUpgrade(null)}>取消</button>
        <button className="btn primary" disabled={busy} onClick={() => void authorize(upgrade)}>授权本次升级</button>
      </DialogActions>
    </Modal>}
    {confirming && <Modal title={restart ? "重启后台？" : "完全退出 NoEnding？"} onClose={() => !busy && setConfirming(null)}>
      {restart ? <>
        {restart.terminals > 0 && <p>重启将结束 {restart.terminals} 个内嵌终端，中断正在执行的操作，未发送的草稿可能丢失。重启后恢复工作中和等待输入的会话。</p>}
        <p>会话记录会保留。来信唤醒、定时指令和远程联机会短暂停顿。</p>
        {restartHint && <Notice tone="warning">{restartHint}</Notice>}
      </> : <p>正在运行的内嵌终端将结束，定时指令和远程联机会暂停。外部会话下次查信或核验身份时可重新唤醒后台。</p>}
      {!restart && quitIds.length > 0 && <label className="check"><input type="checkbox" checked={restore} onChange={e => setRestore(e.target.checked)} />下次启动时恢复工作中和等待输入的会话</label>}
      <DialogActions>
        <button className="btn" disabled={busy} onClick={() => setConfirming(null)}>取消</button>
        <button className={restart?.terminals === 0 ? "btn primary" : "btn danger"}
          disabled={busy || (!!restart && blocked)} onClick={confirm}>
          {restart ? (busy ? "正在重启…" : "确认重启") : (busy ? "正在退出…" : "确认退出")}
        </button>
      </DialogActions>
    </Modal>}
  </section>;
}
