import { useRef, useState, useSyncExternalStore } from "react";
import { answerRestartRequest, currentRestartRequest, subscribeToRestartRequests, type RestartChoice } from "../../app/desktopRestart";
import { Modal } from "../../components/common";
import DialogActions from "../../components/DialogActions";
import Notice from "../../components/Notice";

export default function DesktopRestartDialog() {
  const request = useSyncExternalStore(subscribeToRestartRequests, currentRestartRequest);
  return request && <RestartDialog key={request.event} request={request} />;
}

function RestartDialog({ request }: { request: NonNullable<ReturnType<typeof currentRestartRequest>> }) {
  const answering = useRef(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  async function choose(choice: RestartChoice) {
    if (answering.current) return;
    answering.current = true;
    setBusy(true);
    try {
      await answerRestartRequest(request, choice);
    } catch (cause) {
      setError(`未能提交选择：${String(cause)}`);
      answering.current = false;
      setBusy(false);
    }
  }
  return <Modal title={`在 ${request.appName} 中继续`} onClose={() => void choose("cancel")} closeDisabled={busy}>
    <div className="desktop-restart-copy">
      <p>你可以直接继续对话。如需收发信等协作功能，请重启应用并授权。</p>
      <p className="muted">重启可能中断正在进行的任务。</p>
    </div>
    {error && <Notice tone="error">{error}</Notice>}
    <DialogActions>
      <button type="button" className="btn ghost dialog-actions-leading" disabled={busy} onClick={() => void choose("cancel")}>取消</button>
      <button type="button" className="btn" disabled={busy} onClick={() => void choose("restart")}>重启并授权</button>
      <button type="button" className="btn primary" data-dialog-autofocus disabled={busy} onClick={() => void choose("continue")}>直接打开</button>
    </DialogActions>
  </Modal>;
}
