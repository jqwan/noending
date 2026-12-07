import { useCallback, useEffect, useRef, useState } from "react";
import { Modal, copyToClipboard, openRemoteUrl } from "../../components/common";
import DialogActions from "../../components/DialogActions";
import Icon from "../../components/Icon";
import Notice from "../../components/Notice";
import QRCode from "qrcode";
import { showToast } from "../../components/Toast";
import type { PairTicket, RemoteSettingsApi, RemoteSettingsState } from "./remoteSettingsTypes";

const statusLabels = {
  not_installed: "未检测到 Tailscale",
  not_logged_in: "尚未登录 Tailscale",
  unavailable: "Tailscale 未连接",
  serve_needed: "需要配置私有 HTTPS",
  conflict: "现有 Serve 配置冲突",
  ready: "私有 HTTPS 配置已检测到",
  unknown: "Tailscale 状态未知",
};
function timeLabel(value: string) {
  return new Date(value).toLocaleString();
}
function Copy({ value, label }: { value: string; label: string }) {
  return <button className="btn small ghost" onClick={async () => {
    showToast(await copyToClipboard(value) ? "已复制" : "复制失败，请手动复制");
  }}><Icon name="copy" />{label}</button>;
}

export default function RemoteSettings({ client }: { client: RemoteSettingsApi }) {
  const [state, setState] = useState<RemoteSettingsState | null>(null);
  const [qr, setQr] = useState("");
  const [qrError, setQrError] = useState(false);
  const [ticket, setTicket] = useState<PairTicket | null>(null);
  const [now, setNow] = useState(Date.now);
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const action = useRef(false);
  const reading = useRef(false);
  const version = useRef(0);
  const mounted = useRef(false);
  const [confirm, setConfirm] = useState<{ title: string; text: string; button: string; run: () => Promise<void> } | null>(null);

  const refresh = useCallback(async (probe = false) => {
    if (action.current || reading.current) return;
    reading.current = true;
    const revision = ++version.current;
    try {
      const next = await (probe ? client.probe() : client.state());
      if (mounted.current && revision === version.current) { setState(next); if (!next.enabled) setTicket(null); }
    } catch (e) {
      if (mounted.current && revision === version.current) setError(String(e));
    } finally { reading.current = false; }
  }, [client]);
  useEffect(() => {
    mounted.current = true;
    void refresh(true);
    const timer = window.setInterval(() => { if (!document.hidden) void refresh(); }, 3000);
    return () => { mounted.current = false; version.current++; window.clearInterval(timer); };
  }, [refresh]);
  useEffect(() => {
    let current = true;
    setQr(""); setQrError(false);
    if (state?.enabled && state.access_url) {
      void QRCode.toDataURL(state.access_url, { width: 176, margin: 4 }).then(url => { if (current) setQr(url); }).catch(() => { if (current) setQrError(true); });
    }
    return () => { current = false; };
  }, [state?.enabled, state?.access_url]);
  useEffect(() => {
    if (!ticket) return;
    const timer = window.setInterval(() => setNow(Date.now()), 1000);
    return () => window.clearInterval(timer);
  }, [ticket]);

  async function perform(run: () => Promise<void>) {
    if (action.current) return;
    action.current = true;
    version.current++;
    setBusy(true); setError("");
    try { await run(); }
    catch (e) { if (mounted.current) setError(String(e)); }
    finally {
      action.current = false;
      if (mounted.current) { setBusy(false); setConfirm(null); void refresh(); }
    }
  }

  const expires = ticket && Date.parse(ticket.expires_at);
  const activeTicket = ticket && expires && expires > now ? ticket : null;
  return <section className="ui-section remote-settings" aria-labelledby="remote-settings-title">
    <div className="settings-section-header">
      <div>
        <h3 id="remote-settings-title" className="remote-settings-title"><Icon name="lock" />远程联机</h3>
        <p className="muted small">通过自己的 Tailscale 私网，在手机上接续电脑的 NoEnding。不会开放公网访问。</p>
      </div>
      <button className="btn small ghost icon-button" title="重新检测远程联机" aria-label="重新检测远程联机" disabled={busy} onClick={() => void perform(async () => setState(await client.probe()))}><Icon name="refresh" /></button>
    </div>
    {(error || state?.error) && <Notice>{error || state?.error}</Notice>}
    {!state && !error && <p className="muted">正在读取联机状态…</p>}
    {state && <>
      <div className="inset-card settings-storage-card">
        <div className="settings-storage-card-header">
          <div className="settings-storage-card-title">
            <Icon name="power" />本地服务
            <span className={state.enabled ? "badge" : "badge warn"}>{state.enabled ? "运行中" : "已关闭"}</span>
          </div>
          {state.enabled
            ? <button className="btn small" disabled={busy} onClick={() => setConfirm({
              title: "关闭远程联机？",
              text: "手机连接将断开，已授权设备和电脑上运行的会话会保留。" +
                (state.start_on_launch ? "自动恢复已开启，下次启动 NoEnding 会重新尝试联机。" : ""),
              button: "关闭联机",
              run: async () => { const next = await client.stop(); setState(next); setTicket(null); },
            })}>关闭联机</button>
            : <button className="btn small primary" disabled={busy} onClick={() => void perform(async () => { setState(await client.start()); setState(await client.probe()); })}>启用联机</button>}
        </div>
        <label className="remote-settings-line">
          <input type="checkbox" checked={state.start_on_launch} disabled={busy}
            onChange={event => {
              const enabled = event.currentTarget.checked;
              void perform(async () => setState(await client.setStartOnLaunch(enabled)));
            }} />
          启动 NoEnding 时自动恢复远程联机
        </label>
        <p className="muted small">此选项从下次启动起生效。手机连接需要电脑保持运行且网络在线。</p>
        <div className="remote-settings-line">
          <strong>Tailscale</strong><span className="badge">{statusLabels[state.tailscale.state]}</span>
        </div>
        {state.tailscale.message && <p className="small">{state.tailscale.message}</p>}
        {state.enabled && state.access_url && <>
          <div className="settings-storage-path-box">
            <span className="settings-storage-path-text">{state.access_url}</span>
            <Copy value={state.access_url} label="复制地址" />
          </div>
          {qr && <img className="remote-access-qr" src={qr} alt="手机访问地址二维码" />}{qrError && <Notice tone="warning">二维码生成失败，请在手机手动打开上面的 HTTPS 地址。</Notice>}
          <p className="muted small">二维码仅包含普通访问地址；授权仍需配对。已检测到访问地址，请在手机上实测连接。</p>
        </>}
        {state.enabled && !state.access_url && <Notice tone="warning">本地服务已启动，尚未检测到可用的私有 HTTPS 地址。请完成下方配置并重新检测。</Notice>}
        <details open={state.tailscale.state !== "ready" || undefined}>
          <summary>首次配置与手机使用说明</summary>
          <ol className="remote-settings-guide">
            <li>在电脑和手机安装 Tailscale，登录获准访问同一私网的账户。手机允许 VPN 配置并打开连接。<button className="link" onClick={() => void openRemoteUrl("https://tailscale.com/download")}>官方安装入口</button></li>
            <li>在 Tailscale 管理控制台的 DNS 设置中启用 MagicDNS 和 HTTPS 证书。证书的机器域名会记录到公开证书日志，不代表服务公开。<button className="link" onClick={() => void openRemoteUrl("https://tailscale.com/docs/how-to/set-up-https-certificates")}>HTTPS 配置说明</button></li>
            <li>先启用上方本地服务，再按检测结果配置 Tailscale Serve 私有 HTTPS。不要使用 Funnel，也不要覆盖既有服务规则。停止 NoEnding 不会删除用户的 Serve 配置；若不再需要此映射，请按官方文档核对并手动移除对应规则。<button className="link" onClick={() => void openRemoteUrl("https://tailscale.com/docs/features/tailscale-serve")}>Serve 说明</button>{state.local_port && <span>当前本机端口：{state.local_port}。</span>}</li>
            {state.enabled && state.local_port && state.tailscale.state === "serve_needed" && <li><div className="settings-storage-path-box"><code className="settings-storage-path-text">{`tailscale serve --bg http://127.0.0.1:${state.local_port}`}</code><Copy value={`tailscale serve --bg http://127.0.0.1:${state.local_port}`} label="复制命令" /></div><span className="muted small">请先核对自己的 Serve 配置；仅在明确需要且没有冲突时手动执行。如果终端找不到 tailscale 命令，请按所用系统的 Tailscale 安装说明启用 CLI。</span></li>}
            <li>重新检测后，用手机浏览器打开完整 HTTPS 地址，完成配对。iPhone 可在 Safari 分享菜单中选择“添加到主屏幕”。Android 可在 Chrome 的“更多”菜单中安装网页应用或创建主屏幕快捷方式。</li>
            <li>离开 Wi-Fi 后再用蜂窝网络验证一次。无法访问时检查手机 VPN、电脑电源、Tailscale 登录及私网访问权限，或回到本页重新检测。</li>
          </ol>
        </details>
      </div>
      <div className="inset-card settings-storage-card">
        <div className="settings-storage-card-header">
          <div className="settings-storage-card-title"><Icon name="userPlus" />设备配对</div>
          <button className="btn small" disabled={busy || !state.enabled || !state.access_url || !!activeTicket || !!state.pairing} onClick={() => void perform(async () => { setTicket(await client.createPair()); setNow(Date.now()); })}>生成配对码</button>
        </div>
        <p className="muted small">只有桌面确认的设备才能访问。配对信息短期有效、仅供本人使用，不要分享给他人。</p>
        {activeTicket ? <div className="remote-ticket">
          <div>
            <div className="remote-pair-code">{activeTicket.code}</div>
            <p className="small muted">有效至 {timeLabel(activeTicket.expires_at)}</p>
            <p className="small">在手机配对页输入此码。</p>
            <div className="remote-settings-line"><Copy value={activeTicket.code} label="复制配对码" /><button className="btn small" disabled={busy} onClick={() => void perform(async () => { setState(await client.cancelPair(state.pairing?.id ?? activeTicket.pairing_id)); setTicket(null); })}>取消配对</button></div>
          </div>
        </div> : ticket && <p className="warning">配对码已过期，请重新生成。</p>}
        {state.pairing && [state.pairing].map(request => <div key={request.id} className="remote-settings-device">
          <div><strong>{request.name}</strong><div className="muted small">请求加入 · 有效至 {timeLabel(request.expires_at)}</div></div>
          <div className="remote-settings-line">
            <button className="btn small" disabled={busy} onClick={() => void perform(async () => { setState(await client.decidePair(request.id, false)); setTicket(null); })}>拒绝</button>
            <button className="btn small primary" disabled={busy} onClick={() => void perform(async () => { setState(await client.decidePair(request.id, true)); setTicket(null); })}>确认设备</button>
          </div>
        </div>)}
        <h3>已授权设备</h3>
        {state.devices.length === 0 && <p className="muted small">暂无已授权设备。</p>}
        {state.devices.map(device => <div className="remote-settings-device" key={device.id}>
          <div><strong>{device.name}</strong><div className="muted small">授权于 {timeLabel(device.created_at)}</div></div>
          <button className="btn small ghost danger" disabled={busy} onClick={() => setConfirm({
            title: "撤销设备授权？", text: `${device.name} 将无法继续访问 NoEnding，需重新配对。已经保存的来信不受影响。`, button: "撤销授权",
            run: async () => { setState(await client.revoke(device.id)); },
          })}>撤销</button>
        </div>)}
      </div>
    </>}
    {confirm && <Modal title={confirm.title} onClose={() => setConfirm(null)} closeDisabled={busy}>
      <p>{confirm.text}</p><DialogActions><button className="btn" disabled={busy} onClick={() => setConfirm(null)}>取消</button><button className="btn danger" disabled={busy} onClick={() => void perform(confirm.run)}>{confirm.button}</button></DialogActions>
    </Modal>}
  </section>;
}
