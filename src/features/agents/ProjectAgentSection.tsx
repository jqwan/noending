import { useEffect, useRef, useState } from "react";
import ReactMarkdown from "react-markdown";
import remarkGfm from "remark-gfm";
import { api } from "../../api";
import { ActionDialog, ReadFailure } from "../../components/ActionDialog";
import CustomSelect from "../../components/CustomSelect";
import { DetailContent, DetailSection } from "../../components/DetailSection";
import DialogActions from "../../components/DialogActions";
import Icon from "../../components/Icon";
import Notice from "../../components/Notice";
import { useResourceRead } from "../../hooks/useResourceRead";
import type { AgentFile, AgentFileName, ProjectAgent } from "../../types";
import { MD_COMPONENTS } from "../sessions/SessionMessage";
import { agentTemplateCatalog, introLimit } from "./agentTemplates";
import "./agents.css";

const documents = [
  { file: "soul", filename: "SOUL.md", empty: "尚未设定性格与交流方式。" },
  { file: "heartbeat", filename: "HEARTBEAT.md", empty: "尚未设定心跳事项。" },
  { file: "user", filename: "USER.md", empty: "智能体还没有记录对用户的印象。" },
  { file: "agents", filename: "AGENTS.md", empty: "尚未填写运行指南。" },
] as const;

export function AgentMarkdown({ content, label }: { content: string; label: string }) {
  return <DetailContent label={label} className="md-body agent-intro-body">
    <ReactMarkdown remarkPlugins={[remarkGfm]} components={MD_COMPONENTS}>{content}</ReactMarkdown>
  </DetailContent>;
}

type ArchiveProps = {
  projectId: string;
  archived: boolean;
  onSaved: (agent: ProjectAgent, file: AgentFileName) => void;
  onRefresh: () => void;
};

export function AgentIntroduction(props: ArchiveProps & { document: AgentFile }) {
  return <AgentDocument {...props} file="intro" filename="INTRO.md" empty="这个智能体还没有发布展示内容。" />;
}

export default function ProjectAgentSection({ agent, ...props }: ArchiveProps & { agent: ProjectAgent }) {
  return <>
    {documents.map(({ file, filename, empty }) => (
      <AgentDocument key={file} {...props} file={file} filename={filename} empty={empty} document={agent[file]} />
    ))}
  </>;
}

function AgentDocument({ projectId, archived, onSaved, onRefresh, file, filename, empty, document }: ArchiveProps & {
  file: AgentFileName;
  filename: string;
  empty: string;
  document: AgentFile;
}) {
  const { content, revision, state } = document;
  const [editing, setEditing] = useState(false);
  const [draft, setDraft] = useState<{ value: string; revision: string | null } | null>(null);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState("");
  const [restore, setRestore] = useState<{ revision: string | null } | null>(null);
  const editButton = useRef<HTMLButtonElement>(null);
  const returnFocus = useRef(false);
  const conflicted = draft !== null && draft.revision !== revision;
  const isIntro = file === "intro";
  const label = isIntro ? "自我展示" : filename;
  const editLabel = isIntro ? "编辑自我展示" : `编辑 ${filename}`;
  const restoreLabel = `从模板恢复 ${isIntro ? "自我展示" : filename}`;
  const introLength = isIntro ? Array.from((draft?.value ?? content).trim()).length : 0;
  const overLimit = introLength > introLimit;
  const displayContent = isIntro && overLimit
    ? Array.from(content.trim()).slice(0, introLimit - 1).join("") + "…"
    : content;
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
    if (!draft || saving || !canEdit || overLimit) return;
    setSaving(true);
    setError("");
    try {
      onSaved(await api.updateAgentProfile(projectId, expected, { file, content: draft.value }), file);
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
    <DetailSection sectionId={isIntro ? "agent-intro" : `agent-archive-${file}`} label={label} defaultExpanded={isIntro}
      title={<><Icon name={isIntro ? "spark" : "file"} /><span>{label}</span></>}
      status={state !== "current" && !canCreate && <span className="badge warn">{status}</span>}
      actions={canEdit ? ({ expand }) => <>
        <button type="button" className="btn ghost icon-button small" disabled={editing}
          title={restoreLabel} aria-label={restoreLabel} onClick={() => { expand(); setRestore({ revision }); }}>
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
              <button type="button" className="btn small primary" disabled={saving || !canEdit || overLimit}
                onClick={() => void saveDraft(revision)}>覆盖文件修改</button>
            </div>
          </Notice>}
          <textarea className="input textarea" rows={6} value={draft?.value ?? content}
            disabled={saving || !canEdit} aria-label={label} aria-invalid={overLimit} autoFocus
            onChange={event => setDraft({ value: event.target.value, revision: draft ? draft.revision : revision })} />
          {isIntro && <span className="muted small">{introLength} / {introLimit} 字</span>}
          <div className="agent-editor-actions">
            <button type="button" className="btn small" disabled={saving} onClick={closeEditor}>取消</button>
            <button type="button" className="btn small primary" disabled={!draft || saving || !canEdit || overLimit || conflicted}
              onClick={() => { if (draft) void saveDraft(draft.revision); }}>{saving ? "保存中…" : "保存修改"}</button>
          </div>
        </div>
      ) : displayContent.trim() ? (
        <AgentMarkdown label={`${label} 内容`} content={displayContent} />
      ) : <p className="detail-empty">{state === "current" || canCreate ? empty : status}</p>}
      {restore && !archived && <RestoreAgentDocument file={file} title={restoreLabel} filename={filename}
        onClose={() => setRestore(null)} onRestore={async content => {
          try {
            onSaved(await api.updateAgentProfile(projectId, restore.revision, { file, content }), file);
          } catch (error) {
            onRefresh();
            throw error;
          }
        }} />}
    </DetailSection>
  );
}

function RestoreAgentDocument({ file, title, filename, onClose, onRestore }: {
  file: AgentFileName;
  title: string;
  filename: string;
  onClose: () => void;
  onRestore: (content: string) => Promise<void>;
}) {
  const { value, error, retry } = useResourceRead(agentTemplateCatalog, "catalog");
  const [selected, setSelected] = useState("");
  const templates = value?.templates.filter(template => template.documents[file] != null) ?? [];
  const content = templates.find(template => template.id === selected)?.documents[file];

  return <ActionDialog title={title} onClose={onClose}>
    {({ busy, onCancel, run }) => <div className="ui-form">
      {error && <ReadFailure message={error} retry={retry} />}
      {!value && !error && <p className="muted small">正在读取智能体模板…</p>}
      {value && !templates.length && <p className="muted">没有包含 {filename} 的智能体模板。</p>}
      {!!templates.length && <div className="dialog-field">
        <span className="label bold">智能体模板</span>
        <CustomSelect ariaLabel="智能体模板" value={selected} placeholder="选择模板" onChange={setSelected}
          options={templates.map(template => ({ value: template.id, label: template.name }))} disabled={busy} />
      </div>}
      {content != null && <div className="dialog-field">
        <p className="dialog-confirm-copy">恢复后，以下内容会替换当前的 {filename}。</p>
        <AgentMarkdown label="模板内容预览" content={content} />
      </div>}
      <DialogActions>
        <button type="button" className="btn" disabled={busy} onClick={onCancel}>取消</button>
        <button type="button" className="btn primary" disabled={busy || content == null}
          onClick={() => { if (content != null) run(() => onRestore(content)); }}>确认恢复</button>
      </DialogActions>
    </div>}
  </ActionDialog>;
}
