import { useRef, useState } from "react";
import { createPortal } from "react-dom";
import { api } from "../../api";
import { ActionDialog } from "../../components/ActionDialog";
import DialogActions from "../../components/DialogActions";
import Icon from "../../components/Icon";
import { showToast } from "../../components/Toast";
import type { TerminalNotifications } from "../../types";

export default function TerminalManagementControl({ notification, disabled, apply }: {
  notification: TerminalNotifications;
  disabled: boolean;
  apply: (state: TerminalNotifications) => void;
}) {
  const [confirm, setConfirm] = useState(false);
  const [skipHint, setSkipHint] = useState(false);
  const [busy, setBusy] = useState(false);
  const pending = useRef(false);
  const button = useRef<HTMLButtonElement>(null);
  const { terminal_id: terminalId, identity_revision: identity, managed, writing } = notification;
  const title = managed ? "接管终端" : "开启自动托管";

  const setManaged = async (value: boolean) => {
    apply(await api.terminalSetManaged(terminalId, identity, value));
    if (value && skipHint) await api.terminalManagementHint(true);
  };
  const toggle = async () => {
    if (pending.current) return;
    pending.current = true;
    setBusy(true);
    try {
      if (managed || await api.terminalManagementHint()) {
        await setManaged(!managed);
      } else {
        setConfirm(true);
      }
    } catch (reason) {
      showToast(String(reason));
    } finally {
      pending.current = false;
      setBusy(false);
    }
  };

  return <>
    <button ref={button} type="button" className={`btn ghost icon-button${managed ? " is-on" : ""}`}
      title={title} aria-label={title} aria-pressed={managed} disabled={disabled || busy || writing}
      onClick={() => void toggle()}>
      <Icon name={managed ? "lock" : "unlock"} />
    </button>
    {confirm && createPortal(<ActionDialog title="开启自动托管" onClose={() => setConfirm(false)}>
      {({ busy, onCancel, run }) => <>
        <p>开启后，终端会自动提交到期指令和查信提醒。请先处理草稿并退出授权或设置菜单。若无法确认手动输入已提交，终端会保留手动操作。</p>
        <p>托管期间可通过右侧栏发送消息。点击「接管终端」即可恢复手动输入。</p>
        <label><input type="checkbox" checked={skipHint} disabled={busy} onChange={event => setSkipHint(event.target.checked)} /> 不再提示</label>
        <DialogActions>
          <button type="button" className="btn" disabled={busy} onClick={onCancel}>取消</button>
          <button type="button" className="btn primary" disabled={busy} onClick={() => void run(() => setManaged(true))}>开启自动托管</button>
        </DialogActions>
      </>}
    </ActionDialog>, button.current?.closest(".session-content") ?? document.body)}
  </>;
}
