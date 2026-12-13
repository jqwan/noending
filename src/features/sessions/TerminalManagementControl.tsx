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
  const [draftRevision, setDraftRevision] = useState<number | null>(null);
  const [busy, setBusy] = useState(false);
  const pending = useRef(false);
  const button = useRef<HTMLButtonElement>(null);
  const { terminal_id: terminalId, identity_revision: identity, managed, writing } = notification;
  const title = managed ? "接管终端" : "开启自动托管";

  const toggle = async () => {
    if (pending.current) return;
    pending.current = true;
    setBusy(true);
    try {
      if (managed) {
        apply(await api.terminalSetManaged(terminalId, identity, false));
        return;
      }
      // Manual keystrokes do not refresh the ownership snapshot in the header.
      const current = await api.terminalNotifications(terminalId);
      if (current.identity_revision !== identity) throw new Error("终端身份已变化，请重试");
      if (current.waiting) {
        showToast("请先处理运行工具正在等待的确认");
      } else if (current.draft_revision != null) {
        setDraftRevision(current.draft_revision);
      } else {
        apply(await api.terminalSetManaged(terminalId, identity, true));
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
    {draftRevision !== null && createPortal(<ActionDialog title="开启自动托管" onClose={() => setDraftRevision(null)}>
      {({ busy, onCancel, run }) => <>
        <p>无法判断终端里是否还有草稿。自动提交到期指令或查信提醒时，可能会一起发送未提交的内容。</p>
        <p>请确认输入框已清空，并已退出授权或设置菜单。</p>
        <DialogActions>
          <button type="button" className="btn" disabled={busy} onClick={onCancel}>取消</button>
          <button type="button" className="btn primary" disabled={busy || disabled || writing}
            onClick={() => void run(async () => apply(await api.terminalSetManaged(terminalId, identity, true, draftRevision)))}>
            确认无草稿，开启托管
          </button>
        </DialogActions>
      </>}
    </ActionDialog>, button.current?.closest(".session-content") ?? document.body)}
  </>;
}
