import { useCallback, useEffect, useRef, useState } from "react";
import QRCode from "qrcode";
import { Modal, copyToClipboard, openRemoteUrl } from "../../components/common";
import { DetailList, DetailListRow, DetailLoading } from "../../components/DetailSection";
import DialogActions from "../../components/DialogActions";
import Icon, { type IconName } from "../../components/Icon";
import Notice from "../../components/Notice";
import { showToast } from "../../components/Toast";
import type { PairTicket, RemoteSettingsApi, RemoteSettingsState } from "./remoteSettingsTypes";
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
      <li><strong>连接手机</strong><p>重新检测后，点击「添加设备」并生成配对码，用手机扫码提交，再回到电脑确认。连接后可从手机浏览器添加到主屏幕。切换到蜂窝网络后如无法访问，请检查手机 VPN、电脑是否在线以及私网访问权限。</p></li>
    </ol>
  </Modal>;
}

function AccessAddress({ url, code }: { url: string; code?: string }) {
  const [qr, setQr] = useState("");
  const [failed, setFailed] = useState(false);
  useEffect(() => {
    let current = true;
    void QRCode.toDataURL(code ? url + "#pair=" + code : url, { width: 176, margin: 4 })
      .then(result => { if (current) setQr(result); })
      .catch(() => { if (current) setFailed(true); });
    return () => { current = false; };
  }, [url, code]);
  return <div className="remote-address">
    {qr && <img src={qr} alt="手机访问地址二维码" width="132" height="132" />}
    <div><strong>用手机打开访问地址</strong>
      <p className="muted small">{failed ? "二维码生成失败，可复制地址到手机浏览器打开。" : code ? "扫码自动填入配对码。请勿分享此二维码。" : "生成配对码后扫码，可免去手动输入。"}</p>
      <div className="remote-address-link"><code>{url}</code><Copy value={url} label="复制地址" /></div>
    </div>
  </div>;
}

export default function RemoteSettings({ client }: { client: RemoteSettingsApi }) {
  const [expanded, setExpanded] = useState(false);
  const [state, setState] = useState<RemoteSettingsState | null>(null);
  const [panel, setPanel] = useState<"pair" | "guide" | null>(null);
  const [issued, setTicket] = useState<(PairTicket & { address: string }) | null>(null);
  const ticket = issued?.address === state?.access_url ? issued : null;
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
    if (!ticket) return;
    const timer = window.setTimeout(() => setTicket(null), Math.max(0, Date.parse(ticket.expires_at) - Date.now()));
    return () => window.clearTimeout(timer);
  }, [ticket]);
  useEffect(() => {
    if (!state?.enabled || !state.access_url) {
      setPanel(current => current === "pair" ? null : current);
      setTicket(null);
    }
  }, [state?.enabled, state?.access_url]);
  useEffect(() => {
    if (state?.pairing || (issued && issued.address !== state?.access_url)) setTicket(null);
  }, [issued, state?.access_url, state?.pairing]);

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

  const [filesFor, setFilesFor] = useState<string>();
  const request = state?.pairing;
  const pendingDevice = request && <DetailListRow icon={<Icon name="userPlus" />} title={request.name}
    description={<>
      请求配对 · 有效至 {new Date(request.expires_at).toLocaleTimeString()}
      <br />{request.client_origin === "tauri://localhost" ? "NoEnding 桌面端" : request.client_origin || "本站网页"}
      <br />可查看会话、项目和任务，向信箱和终端发消息，接续会话。
      <label className="remote-file-consent"><input type="checkbox" checked={filesFor === request.id}
        onChange={e => setFilesFor(e.target.checked ? request.id : undefined)} />允许预览普通项目文件（含隐藏文件）</label>
    </>}
    actions={<>
      <IconAction icon="close" label={`拒绝 ${request.name}`} disabled={busy}
        onClick={() => void perform(async () => setState(await client.decidePair(request.id, false)))} />
      <button className="btn small primary" disabled={busy} onClick={() => void perform(async () => {
        setState(await (filesFor === request.id ? client.decidePair(request.id, true, true) : client.decidePair(request.id, true)));
        setPanel(null);
      })}><Icon name="check" />确认设备</button>
    </>} />;

  return <section className="ui-section remote-settings" aria-labelledby="remote-settings-title">
    <header className="settings-section-header">
      <div><h3 id="remote-settings-title"><button type="button" className="detail-section-toggle" aria-expanded={expanded}
        aria-controls="remote-settings-body" onClick={() => setExpanded(value => !value)}>
        <Icon name="lock" />远程联机<Icon name={expanded ? "chevronDown" : "chevronRight"} />
      </button></h3><p className="muted small">通过 Tailscale 私网连接手机和电脑，或与另一台 NoEnding 互通信箱。</p></div>
      {expanded && state && <IconAction icon="info" label="联机配置指南" onClick={() => setPanel("guide")} />}
    </header>
    <div id="remote-settings-body" hidden={!expanded}>
      {(error || readError) && panel !== "pair" && <Notice tone="error">{error || readError}</Notice>}
      {!state && (readError ? <button className="btn small" onClick={() => { setReadError(""); void refresh(); }}>重试读取</button>
        : expanded && <DetailLoading>正在读取联机状态…</DetailLoading>)}
      {state && <>
        {state.error && <Notice tone="error">{state.error}</Notice>}
        <DetailListRow icon={<Icon name="desktop" />} title="本地服务"
          meta={<span className={state.enabled ? "badge success" : "badge"}>{state.enabled ? "运行中" : "已关闭"}</span>}
          actions={<IconAction icon="power" label={state.enabled ? "关闭联机" : "启用联机"} disabled={busy} onClick={toggleService} />} />
        <label className="settings-start-option">
          <span className="detail-list-icon"><Icon name="bolt" /></span>
          <span>启动 NoEnding 时自动恢复远程联机</span>
          <input className="setting-switch" type="checkbox" checked={state.start_on_launch} disabled={busy} onChange={event => {
            const enabled = event.currentTarget.checked;
            void perform(async () => setState(await client.setStartOnLaunch(enabled)));
          }} />
        </label>
        <DetailListRow icon={<Icon name="shield" />} title="Tailscale" description={state.tailscale.state === "ready" ? state.tailscale.dns_name
            : state.tailscale.state !== "unknown" && state.tailscale.message}
          meta={probing ? "正在检测…" : statusLabels[state.tailscale.state]} actions={<IconAction icon="refresh" label="重新检测远程联机" disabled={busy}
            onClick={probe} />} />
        <div className="remote-devices-heading"><h4>已授权设备 <span className="muted">{state.devices.length}</span></h4>
          <button className="btn small" disabled={busy || !state.enabled || !state.access_url} onClick={() => setPanel("pair")}>
            <Icon name="plus" />添加设备</button></div>
        {panel !== "pair" && pendingDevice}
        {state.devices.length ? <DetailList label="已授权设备" compact>{state.devices.map(device =>
          <DetailListRow key={device.id} icon={<Icon name="shieldCheck" />} title={device.name}
            description={[`授权于 ${new Date(device.created_at).toLocaleString()}`, device.client_origin === "tauri://localhost" ? "桌面端" : device.client_origin, device.allow_project_files && "可预览文件"].filter(Boolean).join(" · ")}
            actions={<IconAction icon="trash" label={`撤销 ${device.name} 的授权`} danger disabled={busy}
              onClick={() => setConfirm({ title: "撤销设备授权？", text: `${device.name} 将无法继续访问 NoEnding，需重新配对。`,
                button: "撤销授权", run: async () => setState(await client.revoke(device.id)),
              })} />} />)}</DetailList> : <p className="muted small">暂无已授权设备。</p>}
        {expanded && <WorkspaceLinksSettings enabled={state.enabled} canInvite={!!state.access_url} />}
      </>}
    </div>
    {state && panel === "guide" && <ConnectionGuide state={state} onClose={() => setPanel(null)} />}
    {state?.enabled && state.access_url && panel === "pair" && <Modal title="添加设备" onClose={() => setPanel(null)} closeDisabled={busy}>
      {(error || readError) && <Notice tone="error">{error || readError}</Notice>}
      <AccessAddress key={ticket?.pairing_id ?? state.access_url} url={state.access_url} code={ticket?.code} />
      {pendingDevice ?? <div className="remote-ticket">
        <div><strong>{ticket ? "一次性配对码" : "手机配对"}</strong><p className="muted small">{ticket
          ? `有效至 ${new Date(ticket.expires_at).toLocaleTimeString()}` : "也可以在另一台电脑的工作区切换器中添加。"}</p></div>
        {ticket ? <div className="remote-code-actions"><code>{ticket.code}</code>
          <Copy value={ticket.code} label="复制配对码" /><IconAction icon="close" label="取消配对" disabled={busy}
            onClick={() => void perform(async () => { setState(await client.cancelPair(ticket.pairing_id)); setTicket(null); })} /></div>
          : <button className="btn small primary" disabled={busy}
              onClick={() => {
                const address = state.access_url;
                if (address) void perform(async () => setTicket({ ...await client.createPair(), address }));
              }}>生成配对码</button>}
      </div>}
    </Modal>}
    {confirm && <Modal title={confirm.title} onClose={() => setConfirm(null)} closeDisabled={busy}>
      <p>{confirm.text}</p><DialogActions><button className="btn" disabled={busy} onClick={() => setConfirm(null)}>取消</button>
        <button className="btn danger" disabled={busy} onClick={() => void perform(confirm.run)}>{confirm.button}</button></DialogActions>
    </Modal>}
  </section>;
}
