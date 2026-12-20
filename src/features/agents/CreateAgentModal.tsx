import { useId, useState } from "react";
import { api } from "../../api";
import { ReadFailure } from "../../components/ActionDialog";
import { Modal } from "../../components/common";
import CustomSelect from "../../components/CustomSelect";
import DialogActions from "../../components/DialogActions";
import Notice from "../../components/Notice";
import { useResourceRead } from "../../hooks/useResourceRead";
import type { CreateAgentInput } from "../../types";
import { agentDocuments, agentTemplateCatalog } from "./agentTemplates";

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
  const [templateId, setTemplateId] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const { value, error: templatesError, retry } = useResourceRead(agentTemplateCatalog, "catalog", open);
  const templates = value?.templates ?? [];
  const template = templates.find(item => item.id === templateId);
  const documentNames = agentDocuments.filter(({ file }) => template?.documents[file] != null)
    .map(({ filename }) => filename);

  if (!open) return null;

  const canCreate = Boolean(name.trim()) && (templateId === "" || template != null);
  const handleSubmit = async (event: React.FormEvent) => {
    event.preventDefault();
    if (busy || !canCreate) return;
    setBusy(true);
    setError("");
    try {
      const input: CreateAgentInput = { name: name.trim() };
      if (template) input.template = { id: template.id, revision: template.revision };
      const project = await api.createAgentProfile(input);
      onCreated(project.id, project.name);
    } catch (err) {
      setError(String(err));
      if (template) retry();
    } finally {
      setBusy(false);
    }
  };

  return (
    <Modal title="新建智能体" onClose={onClose} closeDisabled={busy}>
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
          <span className="label bold">智能体模板</span>
          <CustomSelect ariaLabel="智能体模板" value={templateId}
            onChange={setTemplateId} disabled={busy}
            options={[{ value: "", label: "空模板" }, ...templates.map(item => ({ value: item.id, label: item.name }))]} />
          {templatesError && <ReadFailure message={templatesError} retry={retry} />}
          {!value && !templatesError && <span className="muted small">正在读取智能体模板…</span>}
          {value && !templates.length && <span className="muted small">可在「智能体 → 智能体模板」中新建模板。</span>}
          {template?.documents.specialty && <span className="agent-card-duty small">职业专长　{template.documents.specialty}</span>}
          {!!documentNames.length && <span className="muted small">写入 {documentNames.join("、")}</span>}
          {template && !documentNames.length && !template.documents.specialty &&
            <span className="muted small">此模板还没有填写内容。</span>}
          {templateId && !template && <span className="muted small">此模板已移除，请重新选择。</span>}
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
  );
}
