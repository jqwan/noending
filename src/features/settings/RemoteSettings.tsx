import { useCallback, useEffect, useRef, useState } from "react";
import QRCode from "qrcode";
import { Modal, copyToClipboard, openRemoteUrl } from "../../components/common";
import { DetailList, DetailListRow, DetailLoading } from "../../components/DetailSection";
import DialogActions from "../../components/DialogActions";
import Icon, { type IconName } from "../../components/Icon";
import Notice from "../../components/Notice";
import { showToast } from "../../components/Toast";
import type { RemoteSettingsApi, RemoteSettingsState } from "./remoteSettingsTypes";
import WorkspaceLinksSettings from "./WorkspaceLinksSettings";

const statusLabels = {
  not_installed: "未检测到 Tailscale",
  not_logged_in: "尚未登录 Tailscale",
  unavailable: "Tailscale 未连接",
  serve_needed: "需要配置私有 HTTPS",
  conflict: "现有 Serve 配置冲突",
  ready: "私有 HTTPS 已就绪",
  unknown: "尚未检测",
};

function IconAction({ icon, label, disabled, danger, onClick }: {
  icon: IconName; label: string; disabled?: boolean; danger?: boolean; onClick: () => void;
}) {
  return <button type="button" className={`btn small ghost icon-button${danger ? " danger" : ""}`}
    title={label} aria-label={label} disabled={disabled} onClick={onClick}><Icon name={icon} /></button>;
}

function Copy({ value, label }: { value: string; label: string }) {
  return <IconAction icon="copy" label={label} onClick={async () => {
    showToast(await copyToClipboard(value) ? "已复制" : "复制失败，请手动复制");
  }} />;
}

function ConnectionGuide({ state, onClose }: { state: RemoteSettingsState; onClose: () => void }) {
  const command = state.enabled && state.local_port && state.tailscale.state === "serve_needed"
    ? `tailscale serve --bg http://127.0.0.1:${state.local_port}` : null;
  return <Modal title="联机配置指南" onClose={onClose}>
    <ol className="remote-settings-guide">
      <li><strong>接入同一私网</strong><p>在两台设备上安装 Tailscale，登录有访问权限的账户。手机需打开 VPN。 <button className="link" onClick={() => void openRemoteUrl("https://tailscale.com/download")}>下载安装</button></p>
        <p>两台电脑互通信箱时，双方都需启用联机。仅邀请方需要完成下面的 HTTPS 和 Serve 配置。另一端在「工作区互联」选择「加入工作区」即可。</p></li>
      <li><strong>开启私有 HTTPS</strong><p>在 Tailscale 管理控制台启用 MagicDNS 和 HTTPS 证书。机器域名会出现在公开证书日志中。 <button className="link" onClick={() => void openRemoteUrl("https://tailscale.com/docs/how-to/set-up-https-certificates")}>证书设置</button></p></li>
      <li><strong>配置 Tailscale Serve</strong><p>启用本地服务后，将私有 HTTPS 映射到本机端口{state.local_port ? ` ${state.local_port}` : ""}。保留已有规则，避免使用 Funnel。关闭联机后可按需手动移除映射。 <button className="link" onClick={() => void openRemoteUrl("https://tailscale.com/docs/features/tailscale-serve")}>Serve 文档</button></p>
        {command && <div className="settings-storage-path-box"><code className="settings-storage-path-text">{command}</code><Copy value={command} label="复制命令" /></div>}
      </li>
      <li><strong>连接手机</strong><p>同账号设备开启直连后，点击「手机访问」扫码即可。其他账号可在页面申请访问，由你在这里确认。连接后可从手机浏览器添加到主屏幕。切换到蜂窝网络后如无法访问，请检查手机 VPN、电脑是否在线以及私网访问权限。</p></li>
    </ol>
  </Modal>;
}

function AccessAddress({ url }: { url: string }) {
  const [qr, setQr] = useState("");
  const [failed, setFailed] = useState(false);
  useEffect(() => {
    let current = true;
    void QRCode.toDataURL(url, { width: 176, margin: 4 })
      .then(result => { if (current) setQr(result); })
      .catch(() => { if (current) setFailed(true); });
    return () => { current = false; };
  }, [url]);
  return <div className="remote-address">
    {qr && <img src={qr} alt="手机访问地址二维码" width="132" height="132" />}
    <div><strong>用手机打开访问地址</strong>
      <p className="muted small">{failed ? "二维码生成失败，可复制地址到手机浏览器打开。" : "扫码打开工作区，也可以复制地址。"}</p>
      <div className="remote-address-link"><code>{url}</code><Copy value={url} label="复制地址" /></div>
    </div>
  </div>;
}

export default function RemoteSettings({ client }: { client: RemoteSettingsApi }) {
  const [expanded, setExpanded] = useState(false);
  const [state, setState] = useState<RemoteSettingsState | null>(null);
  const [panel, setPanel] = useState<"address" | "guide" | null>(null);
  const [readError, setReadError] = useState("");
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const [probing, setProbing] = useState(false);
  const [confirm, setConfirm] = useState<{ title: string; text: string; button: string; run: () => Promise<void> } | null>(null);
  const action = useRef(false);
  const generation = useRef(0);
  const reading = useRef<number | null>(null);

  const refresh = useCallback(async () => {
    const revision = generation.current;
    if (action.current || reading.current === revision) return;
    reading.current = revision;
    try {
      const next = await client.state();
      if (generation.current === revision) { setState(next); setReadError(""); }
    } catch (failure) {
      if (generation.current === revision) setReadError(String(failure));
    } finally {
      if (reading.current === revision) reading.current = null;
    }
  }, [client]);

  useEffect(() => {
    if (!expanded) return;
    void refresh();
    return () => { generation.current++; };
  }, [expanded, refresh]);

  useEffect(() => {
    if (!expanded || !state?.enabled) return;
    const refreshVisible = () => { if (!document.hidden) void refresh(); };
    const timer = window.setInterval(refreshVisible, 3000);
    document.addEventListener("visibilitychange", refreshVisible);
    return () => {
      window.clearInterval(timer);
      document.removeEventListener("visibilitychange", refreshVisible);
    };
  }, [expanded, state?.enabled, refresh]);

  useEffect(() => {
    if (!state?.enabled || !state.access_url) setPanel(current => current === "address" ? null : current);
  }, [state?.enabled, state?.access_url]);

  async function perform(run: () => Promise<void>) {
    if (action.current) return;
    action.current = true;
    generation.current++;
    setBusy(true);
    setError("");
    setReadError("");
    try { await run(); }
    catch (failure) { setError(String(failure)); }
    finally { action.current = false; setBusy(false); setConfirm(null); }
  }

  function probe() {
    void perform(async () => {
      setProbing(true);
      try { setState(await client.probe()); }
      finally { setProbing(false); }
    });
  }

  function toggleService() {
    if (!state?.enabled) {
      void perform(async () => setState(await client.start()));
      return;
    }
    setConfirm({ title: "关闭远程联机？", button: "关闭联机",
      text: "手机连接将断开，工作区信件暂停投递。已授权设备、工作区配对和电脑上运行的会话会保留。" +
        (state.start_on_launch ? "下次启动 NoEnding 会重新尝试联机。" : ""),
      run: async () => setState(await client.stop()),
    });
  }

  function change(enabled: boolean, id?: string, files?: boolean, terminal = false) {
    if (!state?.account) return;
    const account = state.account;
    void perform(async () => setState(await client.setAccess(account, enabled, id, files, terminal)));
  }

  const devices = [...(state?.devices ?? [])].sort((a, b) =>
    Number(b.access === "pending") - Number(a.access === "pending") ||
    Number(a.access === "blocked") - Number(b.access === "blocked") || a.name.localeCompare(b.name));
  return <section className="ui-section remote-settings" aria-labelledby="remote-settings-title">
    <header className="settings-section-header">
      <div><h3 id="remote-settings-title"><button type="button" className="detail-section-toggle" aria-expanded={expanded}
        aria-controls="remote-settings-body" onClick={() => setExpanded(value => !value)}>
        <Icon name="desktop" />远程联机<Icon name={expanded ? "chevronDown" : "chevronRight"} />
      </button></h3><p className="muted small">通过 Tailscale 访问工作区或互通信箱。</p></div>
      {expanded && state && <IconAction icon="info" label="联机配置指南" onClick={() => setPanel("guide")} />}
    </header>
    <div id="remote-settings-body" hidden={!expanded}>
      {(error || readError) && panel !== "address" && <Notice tone="error">{error || readError}</Notice>}
      {!state && (readError ? <button className="btn small" onClick={() => { setReadError(""); void refresh(); }}>重试读取</button>
        : expanded && <DetailLoading>正在读取联机状态…</DetailLoading>)}
      {state && <>
        {state.error && <Notice tone="error">{state.error}</Notice>}
        <DetailListRow icon={<Icon name="power" />} title="本地服务"
          meta={<span className={state.enabled ? "badge success" : "badge"}>{state.enabled ? "运行中" : "已关闭"}</span>}
          actions={<button className={state.enabled ? "btn small" : "btn small primary"} disabled={busy}
            onClick={toggleService}>{state.enabled ? "关闭联机" : "启用联机"}</button>} />
        <DetailListRow icon={<Icon name="shield" />} title="Tailscale" description={state.tailscale.state === "ready" ? state.tailscale.dns_name
            : state.tailscale.state !== "unknown" && state.tailscale.message}
          meta={probing ? "正在检测…" : statusLabels[state.tailscale.state]} actions={<IconAction icon="refresh" label="重新检测远程联机" disabled={busy}
            onClick={probe} />} />
        <label className="settings-start-option">
          <span className="detail-list-icon"><Icon name="bolt" /></span>
          <span>启动时恢复远程联机</span>
          <input className="setting-switch" type="checkbox" aria-label="启动 NoEnding 时自动恢复远程联机" checked={state.start_on_launch} disabled={busy} onChange={event => {
            const enabled = event.currentTarget.checked;
            void perform(async () => setState(await client.setStartOnLaunch(enabled)));
          }} />
        </label>
        <label className="settings-start-option">
          <span className="detail-list-icon"><Icon name="shieldCheck" /></span>
          <span>允许同账号设备直连{state.account && <span className="settings-row-hint">{state.account}</span>}</span>
          <input className="setting-switch" type="checkbox" checked={state.auto_connect}
            disabled={busy || !state.enabled || !state.account} onChange={event => change(event.currentTarget.checked)} />
        </label>
        <p className="remote-access-hint">开启后，同账号的所有设备均可直连。其他账号需你确认。获准设备可查看工作区、接续会话和发消息。</p>
        <div className="remote-devices-heading"><h4>设备访问 <span className="muted">{state.devices.length}</span></h4>
          <button className="btn small" disabled={busy || !state.enabled || !state.access_url} onClick={() => setPanel("address")}>
            手机访问</button></div>
        {devices.length ? <>
          <p className="remote-device-hint">文件预览包含隐藏文件。终端控制允许新建会话、查看终端输出和输入命令。两项权限均默认关闭。</p>
          <DetailList label="设备访问" compact>{devices.map(device => {
            const pending = device.access === "pending";
            const approved = device.access === "approved";
            const disabled = busy || !state.account || !state.enabled;
            const status = pending ? "待确认" : approved ? device.own ? "同账号直连" : "已授权" : "已阻止";
            return <DetailListRow key={device.id} icon={<Icon name={pending ? "userPlus" : approved ? "shieldCheck" : "shield"} />}
              title={device.name}
              description={device.own ? status : device.account + " · " + status}
              meta={approved && <span className="remote-permissions"><label className="remote-file-consent" title="允许预览普通项目文件（含隐藏文件）">
                文件预览
                <input type="checkbox" className="setting-switch" checked={device.allow_project_files} disabled={disabled}
                  aria-label={`允许预览普通项目文件（含隐藏文件）· ${device.name}`}
                  onChange={event => change(true, device.id, event.currentTarget.checked, !!device.allow_terminal_control)} />
              </label>
              <label className="remote-file-consent" title="允许新建会话及终端控制">
                终端控制
                <input type="checkbox" className="setting-switch" checked={!!device.allow_terminal_control} disabled={disabled}
                  aria-label={`允许新建会话及终端控制 · ${device.name}`}
                  onChange={event => {
                    const account = state.account;
                    if (!account) return;
                    if (!event.currentTarget.checked) return change(true, device.id, device.allow_project_files);
                    setConfirm({
                      title: "允许终端控制？", button: "允许终端控制",
                      text: `“${device.name}”（${device.account}）可以在这台电脑上新建会话、读取终端输出、输入命令和确认操作，即使未开启文件预览也可能访问文件。请仅授权你信任的设备及其本机程序。`,
                      run: async () => setState(await client.setAccess(account, true, device.id, device.allow_project_files, true)),
                    });
                  }} />
              </label></span>}
              actions={<>
                {(pending || approved) && <button className="btn small ghost danger" disabled={disabled}
                  onClick={() => change(false, device.id)}>{pending ? "拒绝" : "阻止"}</button>}
                {!approved && <button className={pending ? "btn small primary" : "btn small"} disabled={disabled || (device.own && !state.auto_connect)}
                  onClick={() => change(true, device.id)}>{pending ? "允许访问" : "恢复访问"}</button>}
              </>} />;
          })}</DetailList>
        </> : <p className="remote-device-hint">暂无访问设备。</p>}
        {expanded && <WorkspaceLinksSettings enabled={state.enabled} canInvite={!!state.access_url} />}
      </>}
    </div>
    {state && panel === "guide" && <ConnectionGuide state={state} onClose={() => setPanel(null)} />}
    {state?.enabled && state.access_url && panel === "address" && <Modal title="手机访问" onClose={() => setPanel(null)}>
      <AccessAddress key={state.access_url} url={state.access_url} />
    </Modal>}
    {confirm && <Modal title={confirm.title} onClose={() => setConfirm(null)} closeDisabled={busy}>
      <p>{confirm.text}</p><DialogActions><button className="btn" disabled={busy} onClick={() => setConfirm(null)}>取消</button>
        <button className="btn danger" disabled={busy} onClick={() => void perform(confirm.run)}>{confirm.button}</button></DialogActions>
    </Modal>}
  </section>;
}
