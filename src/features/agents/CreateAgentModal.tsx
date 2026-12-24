import { useId, useState } from "react";
import { api } from "../../api";
import { Modal } from "../../components/common";
import DialogActions from "../../components/DialogActions";
import Notice from "../../components/Notice";
import type { CreateAgentInput } from "../../types";
import { GuideTemplatePicker } from "./ProjectAgentSection";

export default function CreateAgentModal({
  open,
  onClose,
  onCreated,
}: {
  open: boolean;
  onClose: () => void;
  onCreated: (id: string, name: string) => void;
}) {
  const formId = useId();
  const [name, setName] = useState("");
  const [guide, setGuide] = useState("");
  const [picking, setPicking] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  if (!open) return null;

  const canCreate = Boolean(name.trim());
  const handleSubmit = async (event: React.FormEvent) => {
    event.preventDefault();
    if (busy || !canCreate) return;
    setBusy(true);
    setError("");
    try {
      const input: CreateAgentInput = { name: name.trim() };
      if (guide.trim()) input.agents = guide;
      const project = await api.createAgentProfile(input);
      onCreated(project.id, project.name);
    } catch (err) {
      setError(String(err));
    } finally {
      setBusy(false);
    }
  };

  return <>
    <Modal wide title="新建智能体" onClose={onClose} closeDisabled={busy}>
      <form onSubmit={handleSubmit} className="ui-form">
        {error && <Notice tone="error">{error}</Notice>}
        <div className="dialog-field">
          <label className="label bold" htmlFor={`${formId}-name`}>名称</label>
          <input
            id={`${formId}-name`}
            type="text"
            className="input"
            value={name}
            onChange={(e) => setName(e.target.value)}
            placeholder="如 Atlas、林澈"
            data-dialog-autofocus
            required
            disabled={busy}
          />
        </div>

        <div className="dialog-field">
          <div className="row between">
            <label className="label bold" htmlFor={`${formId}-guide`}>运行指南（AGENTS.md）</label>
            <button type="button" className="btn small" disabled={busy}
              onClick={() => setPicking(true)}>选择运行指南模板</button>
          </div>
          <textarea id={`${formId}-guide`} className="input textarea" rows={6} disabled={busy}
            placeholder="留空时使用默认运行指南" value={guide} onChange={event => setGuide(event.target.value)} />
        </div>

        <p className="small muted">智能体可查阅全部普通项目的会话、摘要和任务，并读写普通项目目录。其他智能体的私人档案不开放。</p>
        <DialogActions>
          <button
            type="button"
            className="btn ghost"
            onClick={onClose}
            disabled={busy}
          >
            取消
          </button>
          <button
            type="submit"
            className="btn primary"
            disabled={busy || !canCreate}
          >
            {busy ? "创建中…" : "创建智能体"}
          </button>
        </DialogActions>
      </form>
    </Modal>
    {picking && <GuideTemplatePicker allowDefault onClose={() => setPicking(false)} onFill={content => {
      setGuide(content);
      setPicking(false);
    }} />}
  </>;
}
