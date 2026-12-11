import { useEffect, useId, useState, type ReactNode } from "react";
import ReactMarkdown from "react-markdown";
import remarkGfm from "remark-gfm";
import { api } from "../../api";
import { Modal } from "../../components/common";
import { DetailList, DetailListRow, DetailLoading } from "../../components/DetailSection";
import DialogActions from "../../components/DialogActions";
import { SearchField } from "../../components/BoardToolbar";
import Icon from "../../components/Icon";
import Notice from "../../components/Notice";
import type { TeamRole, RoleContent, RoleVersion, RoleTemplate } from "../../types";
import { MD_COMPONENTS } from "../sessions/SessionMessage";
import "../agents/agents.css";
import "./roles.css";

export const emptyRole: RoleContent = { name: "", description: "", prompt: "" };
export const versionOf = ({ id, revision }: RoleVersion) => ({ id, revision });
export const inputOf = ({ name, description, prompt }: RoleContent) => ({ name, description, prompt });

function useTemplates() {
  const [templates, setTemplates] = useState<RoleTemplate[] | null>(null);
  const [error, setError] = useState("");
  const [warnings, setWarnings] = useState<string[]>([]);
  const [attempt, setAttempt] = useState(0);
  useEffect(() => {
    let active = true;
    setError("");
    api.listRoleTemplates().then(result => {
      if (active) { setTemplates(result.templates); setWarnings(result.unreadable_templates); }
    })
      .catch(failure => { if (active) setError(String(failure)); });
    return () => { active = false; };
  }, [attempt]);
  return { templates, error, warnings, refresh: () => setAttempt(value => value + 1) };
}

function TemplateFeedback({ error, loading, refresh }: { error: string; loading: boolean; refresh: () => void }) {
  if (error) return <Notice tone="error">读取职位模板失败。{error} <button className="btn small" onClick={refresh}>重试</button></Notice>;
  return loading ? <DetailLoading>正在读取职位模板…</DetailLoading> : null;
}

export function FileWarnings({ failures, message }: { failures: string[]; message: string }) {
  if (!failures.length) return null;
  return <Notice tone="warning" role="status">
    {message}
    <ul>{failures.map((failure, index) => <li key={index}>{failure}</li>)}</ul>
  </Notice>;
}

export function RoleFields({ value, disabled, onChange, defaultName = false, readOnlyName = false }: {
  value: RoleContent; disabled: boolean; onChange: (input: RoleContent) => void; defaultName?: boolean; readOnlyName?: boolean;
}) {
  const id = useId();
  return <>
    <label htmlFor={`${id}-name`} className="label bold">{defaultName ? "默认职位名称" : "职位名称"}</label>
    <input id={`${id}-name`} type="text" className="input" autoFocus={!defaultName && !readOnlyName} required disabled={disabled} readOnly={readOnlyName} value={value.name}
      onChange={event => onChange({ ...value, name: event.target.value })} />
    <label htmlFor={`${id}-description`} className="label bold">简介（可选）</label>
    <input id={`${id}-description`} type="text" className="input" disabled={disabled} value={value.description}
      onChange={event => onChange({ ...value, description: event.target.value })} />
    <label htmlFor={`${id}-prompt`} className="label bold">职位提示词（可选）</label>
    <textarea id={`${id}-prompt`} className="input textarea" rows={6} disabled={disabled} value={value.prompt}
      placeholder="支持 Markdown，可写职责、交付要求或角色设定。"
      onChange={event => onChange({ ...value, prompt: event.target.value })} />
  </>;
}

export function ContentPreview({ current, next }: { current: RoleContent; next: RoleContent }) {
  const fields = [
    { label: "简介", before: current.description, after: next.description },
    { label: "职位提示词", before: current.prompt, after: next.prompt },
  ].filter(field => field.before !== field.after);
  return fields.length ? <dl className="team-role-preview">
    {fields.map(field => <div key={field.label}>
      <dt className="label bold">{field.label}</dt>
      <dd><span className="muted small">当前</span><p className="detail-description">{field.before || "（空）"}</p></dd>
      <dd><span className="muted small">应用后</span><p className="detail-description">{field.after || "（空）"}</p></dd>
    </div>)}
  </dl> : <p className="muted small">简介和提示词一致。</p>;
}

export function RoleListRow({ role, meta, actions, onEdit, onOpenTemplate }: {
  role: TeamRole;
  meta?: ReactNode;
  actions?: ReactNode;
  onEdit?: () => void;
  onOpenTemplate?: (template: RoleTemplate) => void;
}) {
  const [expanded, setExpanded] = useState(false);
  const detailId = useId();
  const hasPrompt = Boolean(role.prompt.trim());
  const template = role.template;
  const templateLabel = template && <>模板 · {template.template_name}{role.customized && " · 已自定义"}</>;
  const templateLink = template && onOpenTemplate && (
    <button type="button" className="link small team-role-template-link" onClick={() => onOpenTemplate(template)}>{templateLabel}</button>
  );
  const templateDescription = templateLink ? null : templateLabel;
  const canExpand = hasPrompt || Boolean(templateLink);
  return <div className="team-role-item">
    <DetailListRow icon={<Icon name="file" />} title={role.name} meta={meta}
      description={(role.description || templateDescription) && <>
        {role.description && <span>{role.description}</span>}
        {templateDescription && <span className="team-role-template">{templateDescription}</span>}
      </>}
      onOpen={canExpand ? () => setExpanded(open => !open) : undefined}
      openLabel={role.name} disclosure={canExpand ? { expanded, controls: detailId } : undefined}
      actions={(actions || onEdit) && <>
        {actions}
        {onEdit && <button type="button" className="btn ghost icon-button small"
          aria-label={`编辑职位 ${role.name}`} title="编辑职位" onClick={onEdit}><Icon name="edit" /></button>}
      </>} />
    {canExpand && <div id={detailId} role="region" aria-label={`${role.name}${templateLink ? "职位内容" : "提示词"}`}
      className="team-role-details" hidden={!expanded}>
      {templateLink}
      {hasPrompt && <div className="md-body agent-intro-body team-role-prompt">
        <ReactMarkdown remarkPlugins={[remarkGfm]} components={MD_COMPONENTS}>{role.prompt}</ReactMarkdown>
      </div>}
    </div>}
  </div>;
}

export function TemplatePicker({ onClose, onPick }: { onClose: () => void; onPick: (template: RoleTemplate) => void }) {
  const { templates, error, warnings, refresh } = useTemplates();
  const [query, setQuery] = useState("");
  const term = query.trim().toLocaleLowerCase();
  const matches = templates?.filter(template => [template.template_name, template.name, template.description]
    .some(text => text.toLocaleLowerCase().includes(term)));
  return <Modal title="从模板添加职位" onClose={onClose}>
    <TemplateFeedback error={error} loading={templates === null} refresh={refresh} />
    <FileWarnings failures={warnings} message="以下职位模板无法读取。" />
    {templates?.length ? <div className="ui-form">
      <SearchField label="搜索职位模板" placeholder="按模板名称、职位或简介搜索" value={query} onChange={setQuery} />
      {matches?.length ? <DetailList label="可用职位模板">
        {matches.map(template => <DetailListRow key={template.id} icon={<Icon name="file" />} title={template.template_name}
          description={[template.name === template.template_name ? "" : template.name, template.description].filter(Boolean).join(" · ")}
          onOpen={() => onPick(template)} openLabel={`选择模板 ${template.template_name}`} />)}
      </DetailList> : <p className="detail-empty">没有匹配的职位模板。</p>}
    </div> : templates && <p className="detail-empty">可在「团队与模板」看板新建模板。</p>}
    <DialogActions><button className="btn" onClick={onClose}>取消</button></DialogActions>
  </Modal>;
}
