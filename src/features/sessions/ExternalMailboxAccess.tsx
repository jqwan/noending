import { useState } from "react";
import { api } from "../../api";
import { copyToClipboard, Modal } from "../../components/common";
import DialogActions from "../../components/DialogActions";
import Icon from "../../components/Icon";
import Notice from "../../components/Notice";
import { showToast } from "../../components/Toast";

export default function ExternalMailboxAccess({ sessionId }: { sessionId?: string }) {
  const [open, setOpen] = useState(false);
  const [code, setCode] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");

  const close = () => {
    setOpen(false);
    setCode("");
    setError("");
  };
  const changeAccess = async (approve: boolean) => {
    setBusy(true);
    setError("");
    try {
      if (sessionId === undefined) {
        if (approve) await api.approveExternalConnector(code.trim());
        else await api.revokeExternalConnector();
        showToast(approve ? "已授权 Codex 连接器发信" : "已撤销 Codex 连接器发信授权");
      } else {
        if (approve) await api.approveExternalSession(sessionId, code.trim());
        else await api.revokeExternalSession(sessionId);
        showToast(approve ? "已授权当前外部会话使用信箱" : "已撤销外部信箱授权");
      }
      close();
    } catch (err) {
      setError(String(err));
    } finally {
      setBusy(false);
    }
  };
  const copyConfig = async () => {
    setError("");
    try {
      const config = await api.externalSessionMcpConfig();
      if (await copyToClipboard(config)) showToast("已复制 Codex MCP 配置");
      else setError("无法复制 MCP 配置");
    } catch (err) {
      setError(String(err));
    }
  };

  const connector = sessionId === undefined;
  const title = connector ? "Codex 连接器发信授权" : "外部信箱授权";
  return <>
    {connector
      ? <button type="button" className="btn small" onClick={() => setOpen(true)}>手动授权</button>
      : <button type="button" className="btn small ghost icon-button" aria-label={title} title={title} onClick={() => setOpen(true)}><Icon name="lock" /></button>}
    {open && <Modal title={title} closeDisabled={busy} onClose={close}>
      <p>首次使用时，将 MCP 配置添加到 Codex 的 <code>config.toml</code>。{connector
        ? <>在任意一条已同步的 Codex 会话中调用 <code>external_connector_pair</code>，再输入它返回的配对码。确认后，由此连接器处理的会话都能以各自的身份发信。</>
        : <>在对应的 Codex 会话中调用 <code>external_session_pair</code>，再输入它返回的配对码。</>}</p>
      <button type="button" className="btn small" disabled={busy} onClick={() => void copyConfig()}>复制 Codex MCP 配置</button>
      <p className="muted small">配对码 5 分钟内有效。{connector ? "查阅信箱仍需会话授权。" : "此处可撤销这条会话的外部信箱权限。"}连接器或 NoEnding 退出后需要重新配对。</p>
      <form className="ui-form" onSubmit={event => { event.preventDefault(); if (!busy && code.trim()) void changeAccess(true); }}>
        <label className="field"><span>配对码</span><input data-dialog-autofocus value={code} disabled={busy} autoComplete="off" spellCheck={false} onChange={event => setCode(event.target.value)} /></label>
        {error && <Notice role="alert">{error}</Notice>}
        <DialogActions>
          <button type="button" className="btn" disabled={busy} onClick={() => void changeAccess(false)}>撤销授权</button>
          <button type="submit" className="btn primary" disabled={busy || !code.trim()}>确认授权</button>
        </DialogActions>
      </form>
    </Modal>}
  </>;
}
