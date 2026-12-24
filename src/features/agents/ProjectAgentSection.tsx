import { useEffect, useRef, useState } from "react";
import ReactMarkdown from "react-markdown";
import remarkGfm from "remark-gfm";
import { api } from "../../api";
import TemplatePicker from "../TemplatePicker";
import { DetailContent, DetailSection } from "../../components/DetailSection";
import Icon from "../../components/Icon";
import Notice from "../../components/Notice";
import { useResourceRead } from "../../hooks/useResourceRead";
import type { ProjectAgent } from "../../types";
import { MD_COMPONENTS } from "../sessions/SessionMessage";
import { agentTemplateCatalog } from "./agentTemplates";
import "./agents.css";

const filename = "AGENTS.md";

export function AgentMarkdown({ content, label }: { content: string; label: string }) {
  return <DetailContent label={label} className="md-body agent-document-body">
    <ReactMarkdown remarkPlugins={[remarkGfm]} components={MD_COMPONENTS}>{content}</ReactMarkdown>
  </DetailContent>;
}

export default function ProjectAgentSection({ projectId, agent, archived, onSaved, onRefresh }: {
  projectId: string;
  agent: ProjectAgent;
  archived: boolean;
  onSaved: (agent: ProjectAgent) => void;
  onRefresh: () => void;
}) {
  const { content, revision, state } = agent.agents;
  const [editing, setEditing] = useState(false);
  const [draft, setDraft] = useState<{ value: string; revision: string | null } | null>(null);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState("");
  const [picker, setPicker] = useState<{ revision: string | null } | null>(null);
  const editButton = useRef<HTMLButtonElement>(null);
  const returnFocus = useRef(false);
  const conflicted = draft !== null && draft.revision !== revision;
  const editLabel = `编辑 ${filename}`;
  const pickLabel = "选择运行指南模板";
  const canCreate = state === "missing";
  const canEdit = !archived && (revision !== null || canCreate);

  useEffect(() => {
    if (!editing && returnFocus.current) {
      returnFocus.current = false;
      editButton.current?.focus();
    }
  }, [editing]);

  function closeEditor() {
    returnFocus.current = true;
    setDraft(null);
    setError("");
    setEditing(false);
  }

  async function saveDraft(expected: string | null) {
    if (!draft || saving || !canEdit) return;
    setSaving(true);
    setError("");
    try {
      onSaved(await api.updateAgentProfile(projectId, expected, { file: "agents", content: draft.value }));
      closeEditor();
    } catch (error) {
      setError(`保存 ${filename} 失败：${String(error)}`);
      onRefresh();
    } finally {
      setSaving(false);
    }
  }

  const status = state === "missing" ? "文件缺失" : "无法读取";

  return (
    <DetailSection sectionId="agent-archive-agents" label={filename} defaultExpanded={false}
      title={<><Icon name="file" /><span>{filename}</span></>}
      status={state !== "current" && <span className="badge warn">{status}</span>}
      actions={canEdit ? ({ expand }) => <>
        <button type="button" className="btn ghost icon-button small" disabled={saving}
          title={pickLabel} aria-label={pickLabel} onClick={() => {
            expand();
            setPicker({ revision: draft ? draft.revision : revision });
          }}>
          <Icon name="adopt" />
        </button>
        <button ref={editButton} type="button" className="btn ghost icon-button small"
          disabled={editing} title={editLabel} aria-label={editLabel}
          onClick={() => { expand(); setError(""); setEditing(true); }}><Icon name="edit" /></button>
      </> : undefined}>
      {error && <Notice tone="error">{error}</Notice>}
      {editing && !archived ? (
        <div className="instructions-editor">
          {conflicted && <Notice tone="warning">
            {filename} 已在外部修改。
            <div className="agent-editor-actions">
              <button type="button" className="btn small ghost" disabled={saving} onClick={closeEditor}>放弃草稿</button>
              <button type="button" className="btn small primary" disabled={saving || !canEdit}
                onClick={() => void saveDraft(revision)}>覆盖文件修改</button>
            </div>
          </Notice>}
          <textarea className="input textarea" rows={6} value={draft?.value ?? content}
            disabled={saving || !canEdit} aria-label={filename} autoFocus
            onChange={event => setDraft({ value: event.target.value, revision: draft ? draft.revision : revision })} />
          <div className="agent-editor-actions">
            <button type="button" className="btn small" disabled={saving} onClick={closeEditor}>取消</button>
            <button type="button" className="btn small primary" disabled={!draft || saving || !canEdit || conflicted}
              onClick={() => { if (draft) void saveDraft(draft.revision); }}>{saving ? "保存中…" : "保存修改"}</button>
          </div>
        </div>
      ) : content.trim() ? (
        <AgentMarkdown label={`${filename} 内容`} content={content} />
      ) : <p className="detail-empty">{state === "current" ? "尚未填写运行指南。" : status}</p>}
      {picker && canEdit && <GuideTemplatePicker onClose={() => setPicker(null)} onFill={value => {
        setDraft({ value, revision: picker.revision });
        setError("");
        setPicker(null);
        setEditing(true);
      }} />}
    </DetailSection>
  );
}

export function GuideTemplatePicker({ allowDefault, onClose, onFill }: {
  allowDefault?: boolean;
  onClose: () => void;
  onFill: (content: string) => void;
}) {
  const { value, error, retry } = useResourceRead(agentTemplateCatalog, "catalog");
  const rows = value?.templates.flatMap(({ id, name, documents }) => {
    const content = documents.agents ?? "";
    if (!allowDefault && !content.trim()) return [];
    return [{ id, name, content, draft: content }];
  });
  return <TemplatePicker label="运行指南模板" icon="file" rows={rows} error={error} retry={retry}
    preview={content => content.trim()
      ? <AgentMarkdown label="运行指南预览" content={content} />
      : <p className="detail-empty">使用默认运行指南</p>}
    onClose={onClose} onFill={onFill} />;
}
