import { useRef, useState } from "react";
import { createPortal } from "react-dom";
import { api } from "../../api";
import { invalidateTargets } from "../../app/removedTargets";
import { EVT_TERMINALS } from "../../app/routes";
import { Modal } from "../../components/common";
import DialogActions from "../../components/DialogActions";
import { showToast } from "../../components/Toast";
import { useAgentRuntime } from "../agent-tools/useAgentRuntime";
import type { AgentRuntimeOverrides, TerminalSummary } from "../../types";
import RuntimePopover from "./RuntimePopover";

export type IdleGuard = NonNullable<Parameters<typeof api.terminalReconnect>[3]>;

export default function ChatModel({ terminal, guard, close }: {
  terminal: TerminalSummary; guard?: IdleGuard; close: () => void;
}) {
  const runtime = useAgentRuntime(terminal.agent);
  const [initial] = useState(() => ({ guard, session: terminal.session_id, terminal: terminal.terminal_id }));
  const [busy, setBusy] = useState(false);
  const submitting = useRef(false);
  const [error, setError] = useState("");
  const [choice, choose] = useState<AgentRuntimeOverrides>();
  const invalid = !initial.guard || !guard || initial.terminal !== terminal.terminal_id ||
    initial.session !== terminal.session_id || guard.identity_revision !== initial.guard.identity_revision ||
    guard.activity_revision !== initial.guard.activity_revision || guard.input_revision !== initial.guard.input_revision;
  const apply = async () => {
    if (submitting.current || invalid || !initial.guard || !initial.session || !choice) return;
    submitting.current = true;
    setBusy(true);
    try {
      const launch = await api.terminalReconnect(initial.terminal, initial.session, choice, initial.guard);
      if (!launch.terminal_id) throw new Error("未能确认新终端，请先查看会话状态");
      invalidateTargets({ terminalIds: [initial.terminal] });
      showToast("已按新设置接续会话");
      close();
    } catch (e) {
      setError(String(e));
      window.dispatchEvent(new CustomEvent(EVT_TERMINALS));
    } finally {
      submitting.current = false;
      setBusy(false);
    }
  };
  const used = terminal.activity?.runtime;
  const selected = terminal.activity?.selection;
  const current = selected ? { ...selected,
    effort: selected.model === used?.model && selected.provider === used.provider ? used.effort : null,
  } : used;
  const value = choice ?? (current?.model ? {
    model: current.model, provider: terminal.agent === "pi" ? current.provider ?? null : null, effort: current.effort ?? null,
  } : runtime.settings?.overrides ?? { model: null, provider: null, effort: null });
  return createPortal(<Modal title="切换模型与推理设置" onClose={close} closeDisabled={busy}>
    <p className="muted small">仅重启这条会话的运行工具，保留聊天草稿。本次设置不改变默认模型。</p>
    <div className="chat-model-choice">
      <RuntimePopover floating agent={terminal.agent} runtime={runtime} value={value} onChange={choose}
        disabled={busy || invalid || !runtime.settings} />
    </div>
    {(invalid || error || runtime.error) && <p className="small warning" role="alert">
      {invalid ? "终端状态已变化，请在空闲时重新选择。" : error || runtime.error}
    </p>}
    <DialogActions>
      <button type="button" className="btn" disabled={busy} onClick={close}>取消</button>
      <button type="button" className="btn primary" onClick={() => void apply()} disabled={busy || invalid || !choice || !!error}>
        {busy ? "正在接续…" : "重启并应用"}
      </button>
    </DialogActions>
  </Modal>, document.body);
}
