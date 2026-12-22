import { useCallback, useEffect, useRef, useState } from "react";
import { api } from "../../api";
import type { WorkspaceLinkEdit, WorkspaceLinks } from "../../types";
import { copyToClipboard, Modal } from "../../components/common";
import { DetailList, DetailListRow, DetailLoading } from "../../components/DetailSection";
import DialogActions from "../../components/DialogActions";
import Icon from "../../components/Icon";
import Notice from "../../components/Notice";
import { showToast } from "../../components/Toast";
import { formatDateTime } from "../sessions/sessionDisplay";
import WorkspaceSharing from "./WorkspaceSharing";

type PairAction = "invite" | "join";
type Panel = PairAction | { id: string } | null;
type Edit = (edit: WorkspaceLinkEdit) => Promise<boolean>;

function PairForm({ action, allowed, busy, error, edit, close }: {
  action: PairAction; allowed: boolean; busy: boolean; error: string; edit: Edit; close: () => void;
}) {
  const [name, setName] = useState("");
  const [code, setCode] = useState("");
  const joining = action === "join";
  const longName = Array.from(name.trim()).length > 48;
  const valid = allowed && !busy && !!name.trim() && !longName && (!joining || !!code.trim());
  return <Modal title={joining ? "加入工作区" : "邀请工作区"} onClose={close} closeDisabled={busy}>
    <form className="workspace-pair-form" onSubmit={e => {
      e.preventDefault();
      if (!valid) return;
      void edit(joining ? { type: "join", name: name.trim(), code: code.trim() } : { type: "invite", name: name.trim() });
    }}>
      <p className="small muted">{joining
        ? "请使用同一 Tailscale 私网内可信电脑发来的一次性邀请码。加入端无需配置 Serve。"
        : "只把一次性邀请码交给同一 Tailscale 私网内的可信电脑。对方加入后，请在两台电脑上核对验证码。"}
        配对后需各自选择共享会话。</p>
      <label>本机名称<input type="text" data-dialog-autofocus value={name} disabled={busy} autoComplete="off"
        placeholder="对方看到的工作区名称" onChange={e => setName(e.target.value)} /></label>
      {longName && <Notice>本机名称最多 48 个字符。</Notice>}
      {joining && <label>工作区邀请码<textarea value={code} disabled={busy} rows={3} spellCheck={false}
        autoComplete="off" placeholder="粘贴另一台电脑生成的邀请码" onChange={e => setCode(e.target.value)} /></label>}
      {!allowed && <Notice tone="warning">联机状态已改变，请关闭弹窗并检查联机配置。</Notice>}
      {error && <Notice>{error}</Notice>}
      <DialogActions>
        <button type="button" className="btn" disabled={busy} onClick={close}>取消</button>
        <button type="submit" className="btn primary" disabled={!valid}>{busy ? "正在处理…" : joining ? "请求加入" : "生成邀请码"}</button>
      </DialogActions>
    </form>
  </Modal>;
}

function PairProgress({ state, edit, busy, enabled }: {
  state: WorkspaceLinks; edit: Edit; busy: boolean; enabled: boolean;
}) {
  const { pending, invitation } = state;
  const current = pending ?? invitation;
  if (!current) return null;
  const expired = Date.parse(current.expires_at) <= Date.now();
  return <div className="workspace-pair-progress" role="region" aria-label="工作区配对">
    {pending ? <>
      <strong>{pending.approved ? "等待对方确认" : pending.incoming ? "收到配对请求" : "请求加入工作区"} · <bdi>{pending.name}</bdi></strong>
      <p>请核对验证码 <code>{pending.verification}</code>。两台电脑显示一致时，请分别确认配对。</p>
    </> : invitation && <>
      <strong>一次性工作区邀请码</strong>
      <p className="muted small">在另一台电脑打开「远程联机 → 加入工作区」，粘贴邀请码。</p>
      {!expired && <div className="settings-storage-path-box">
        <code className="settings-storage-path-text">{invitation.code}</code>
        <button className="btn small" disabled={busy} onClick={async () => {
          showToast(await copyToClipboard(invitation.code) ? "已复制邀请码" : "复制失败，请手动复制");
        }}><Icon name="copy" />复制邀请码</button>
      </div>}
    </>}
    <div className="workspace-link-toolbar">
      <span className="small muted">{expired ? "配对已过期" : `有效至 ${formatDateTime(current.expires_at)}`}</span>
      {pending && !pending.approved && !expired ? <>
        <button className="btn small" disabled={busy} onClick={() => void edit({ type: "decide", id: pending.id, accept: false })}>拒绝配对</button>
        <button className="btn small primary" disabled={busy || !enabled}
          onClick={() => void edit({ type: "decide", id: pending.id, accept: true })}>验证码一致，确认配对</button>
      </> : <button className="btn small" disabled={busy} onClick={() => void edit({ type: "cancel" })}>取消工作区配对</button>}
    </div>
  </div>;
}

export default function WorkspaceLinksSettings({ enabled, canInvite }: { enabled: boolean; canInvite: boolean }) {
  const [state, setState] = useState<WorkspaceLinks | null>(null);
  const [panel, setPanel] = useState<Panel>(null);
  const [error, setError] = useState("");
  const [readError, setReadError] = useState("");
  const [busy, setBusy] = useState(false);
  const writing = useRef(false);
  const generation = useRef(0);
  const reading = useRef<number | null>(null);
  const refresh = useCallback(async () => {
    const version = generation.current;
    if (writing.current || reading.current === version) return;
    reading.current = version;
    try {
      const next = await api.workspaceLinks();
      if (generation.current === version) { setState(next); setReadError(""); }
    } catch (reason) {
      if (generation.current === version) setReadError(String(reason));
    } finally {
      if (reading.current === version) reading.current = null;
    }
  }, []);
  useEffect(() => {
    void refresh();
    const visible = () => { if (!document.hidden) void refresh(); };
    const timer = enabled ? window.setInterval(visible, 3000) : undefined;
    document.addEventListener("visibilitychange", visible);
    return () => {
      generation.current++;
      window.clearInterval(timer);
      document.removeEventListener("visibilitychange", visible);
    };
  }, [enabled, refresh]);

  function changePanel(next: Panel) {
    if (!writing.current) { setPanel(next); setError(""); }
  }
  const edit: Edit = async action => {
    if (writing.current) return false;
    writing.current = true;
    generation.current++;
    setBusy(true); setError("");
    try {
      const next = await api.workspaceLinkEdit(action);
      setState(next); setReadError("");
      if (action.type !== "share" && action.type !== "unshare") setPanel(null);
      return true;
    } catch (reason) {
      setError(String(reason));
      return false;
    } finally {
      writing.current = false;
      setBusy(false);
    }
  };
  const link = panel && typeof panel === "object" && state?.links.find(item => item.id === panel.id);
  const pairing = !!(state?.pending || state?.invitation);
  const form = typeof panel === "string" && !pairing ? panel : null;
  const close = () => changePanel(null);
  return <div className="workspace-links">
    <div className="remote-devices-heading">
      <h4>工作区互联{state && <span>{state.links.length}</span>}</h4>
      <div className="workspace-link-toolbar">
        <button className="btn small ghost icon-button" title="刷新工作区互联" aria-label="刷新工作区互联"
          disabled={busy} onClick={() => void refresh()}><Icon name="refresh" /></button>
        {state && !pairing && <>
          <button className="btn small" disabled={busy || !enabled || !canInvite} onClick={() => changePanel("invite")}>邀请工作区</button>
          <button className="btn small" disabled={busy || !enabled} onClick={() => changePanel("join")}>加入工作区</button>
        </>}
      </div>
    </div>
    <p className="small muted">两台 NoEnding 只互通共享会话的信箱。双方都需启用联机，只有邀请方需配置私有 HTTPS。</p>
    {!enabled ? <p className="small muted">联机已关闭。待投递的信件将在恢复联机后继续投递。</p>
      : !canInvite && <p className="small muted">要邀请工作区，请先配置 Tailscale Serve 并重新检测。也可以使用对方的邀请码加入。</p>}
    {!state && !readError && <DetailLoading>正在读取工作区互联…</DetailLoading>}
    {!form && !link && (error || readError) && <Notice>{error || readError}</Notice>}
    {state && <PairProgress state={state} enabled={enabled} busy={busy} edit={edit} />}
    {!!state?.links.length && <DetailList label="已配对工作区" compact>
      {state.links.map(item => <DetailListRow key={item.id} icon={<Icon name="desktop" />} title={<bdi>{item.name}</bdi>}
        titleHint={item.name} description={`共享 ${item.shared.length} 个会话 · 对方开放 ${item.contacts.length} 个 · 待投递 ${item.queued} 封`}
        meta={<span className={enabled && item.online ? "badge success" : "badge"}>{enabled && item.online ? "在线" : "离线"}</span>}
        actions={<button className="btn small" disabled={busy} aria-label={`管理 ${item.name} 的互联`} onClick={() => changePanel({ id: item.id })}>管理</button>} />)}
    </DetailList>}
    {form && <PairForm action={form} allowed={enabled && (form === "join" || canInvite)}
      busy={busy} error={error || readError} edit={edit} close={close} />}
    {link && <WorkspaceSharing key={link.id} link={link} busy={busy} error={error || readError}
      edit={edit} close={close} />}
  </div>;
}
