import { useEffect, useId, useState, type ReactNode } from "react";
import ReactMarkdown from "react-markdown";
import remarkGfm from "remark-gfm";
import { api } from "../../api";
import { Modal } from "../../components/common";
import { DetailList, DetailListRow, DetailLoading, DetailSection } from "../../components/DetailSection";
import DialogActions from "../../components/DialogActions";
import { SearchField } from "../../components/BoardToolbar";
import Icon from "../../components/Icon";
import Notice from "../../components/Notice";
import type { AgentRole, AgentRoleEdit, AgentRoleInput, AgentRoleVersion, RoleTemplate } from "../../types";
import { MD_COMPONENTS } from "../sessions/SessionMessage";
import "./agents.css";

export const emptyRole: AgentRoleInput = { name: "", description: "", prompt: "" };
export const versionOf = ({ id, revision }: AgentRoleVersion) => ({ id, revision });
export const inputOf = ({ name, description, prompt }: AgentRoleInput) => ({ name, description, prompt });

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

export function RoleFields({ value, disabled, onChange, defaultName = false }: {
  value: AgentRoleInput; disabled: boolean; onChange: (input: AgentRoleInput) => void; defaultName?: boolean;
}) {
  const id = useId();
  return <>
    <label htmlFor={`${id}-name`} className="label bold">{defaultName ? "默认职位名称" : "职位名称"}</label>
    <input id={`${id}-name`} type="text" className="input" autoFocus={!defaultName} required disabled={disabled} value={value.name}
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

export function ContentPreview({ current, next }: { current: AgentRoleInput; next: AgentRoleInput }) {
  const fields = [
    { label: "简介", before: current.description, after: next.description },
    { label: "职位提示词", before: current.prompt, after: next.prompt },
  ].filter(field => field.before !== field.after);
  return fields.length ? <dl className="agent-role-preview">
    {fields.map(field => <div key={field.label}>
      <dt className="label bold">{field.label}</dt>
      <dd><span className="muted small">当前</span><p className="detail-description">{field.before || "（空）"}</p></dd>
      <dd><span className="muted small">应用后</span><p className="detail-description">{field.after || "（空）"}</p></dd>
    </div>)}
  </dl> : <p className="muted small">简介和提示词一致。</p>;
}

type AgentView = { mode: "pick" } | { mode: "edit"; role?: AgentRole; template?: RoleTemplate };
export function AgentRolesSection({ projectId, roles, roleError, archived, onRefresh }: {
  projectId: string; roles: AgentRole[]; roleError: string | null; archived: boolean; onRefresh: () => void;
}) {
  const [view, setView] = useState<AgentView | null>(null);
  const [failures, setFailures] = useState<string[]>([]);
  return <>
    <DetailSection sectionId="agent-roles" label="职位"
      title={<><Icon name="file" /><span>{roles.length ? `职位（${roles.length}）` : "职位"}</span></>}
      actions={<>
        <button className="btn ghost icon-button small" type="button" aria-label="刷新职位" title="刷新职位" onClick={onRefresh}><Icon name="refresh" /></button>
        {!archived && <>
          <button type="button" className="btn ghost icon-button small" disabled={!!roleError}
            aria-label="从模板添加职位" title="从模板添加职位" onClick={() => setView({ mode: "pick" })}><Icon name="adopt" /></button>
          <button type="button" className="btn ghost icon-button small" disabled={!!roleError}
            aria-label="新建职位" title="新建职位" onClick={() => setView({ mode: "edit" })}><Icon name="plus" /></button>
        </>}
      </>}>
      {roleError && <Notice tone="error">
        <p>档案中的职位文件无法读取。请修正原文件后刷新。</p>
        <pre className="agent-role-error">{roleError}</pre>
      </Notice>}
      <FileWarnings failures={failures} message="职位操作有未完成的文件更新。" />
      {roles.length ? <DetailList label="智能体职位列表" compact>
        {roles.map(role => <RoleListRow key={role.id} role={role}
          onEdit={archived ? undefined : () => setView({ mode: "edit", role })} />)}
      </DetailList> : !roleError && <p className="detail-empty">尚未添加职位。</p>}
    </DetailSection>
    {view?.mode === "pick" && !archived && <TemplatePicker onClose={() => setView(null)} onPick={template => setView({ mode: "edit", template })} />}
    {view?.mode === "edit" && !archived && <AgentRoleEditor role={view.role} template={view.template}
      onClose={() => setView(null)} onSave={async edit => {
        const result = await api.changeAgentRole(projectId, edit);
        setFailures(result.write_failures);
        setView(null);
        onRefresh();
      }} />}
  </>;
}

export function RoleListRow({ role, meta, actions, onEdit, onOpenTemplate }: {
  role: AgentRole;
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
    <button type="button" className="link small agent-role-template-link" onClick={() => onOpenTemplate(template)}>{templateLabel}</button>
  );
  const templateDescription = templateLink ? null : templateLabel;
  const canExpand = hasPrompt || Boolean(templateLink);
  return <div className="agent-role-item">
    <DetailListRow icon={<Icon name="file" />} title={role.name} meta={meta}
      description={(role.description || templateDescription) && <>
        {role.description && <span>{role.description}</span>}
        {templateDescription && <span className="agent-role-template">{templateDescription}</span>}
      </>}
      onOpen={canExpand ? () => setExpanded(open => !open) : undefined}
      openLabel={role.name} disclosure={canExpand ? { expanded, controls: detailId } : undefined}
      actions={(actions || onEdit) && <>
        {actions}
        {onEdit && <button type="button" className="btn ghost icon-button small"
          aria-label={`编辑职位 ${role.name}`} title="编辑职位" onClick={onEdit}><Icon name="edit" /></button>}
      </>} />
    {canExpand && <div id={detailId} role="region" aria-label={`${role.name}${templateLink ? "职位内容" : "提示词"}`}
      className="agent-role-details" hidden={!expanded}>
      {templateLink}
      {hasPrompt && <div className="md-body agent-intro-body agent-role-prompt">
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
    </div> : templates && <p className="detail-empty">可在「团队与角色」看板新建模板。</p>}
    <DialogActions><button className="btn" onClick={onClose}>取消</button></DialogActions>
  </Modal>;
}

function AgentRoleEditor({ role, template, onClose, onSave }: {
  role?: AgentRole; template?: RoleTemplate; onClose: () => void; onSave: (edit: AgentRoleEdit) => Promise<void>;
}) {
  const id = useId();
  const [input, setInput] = useState(role || template ? inputOf((role ?? template)!) : emptyRole);
  const [action, setAction] = useState<"edit" | "save_as_template" | "publish" | "restore" | "delete">("edit");
  const [templateName, setTemplateName] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const source = role?.template ?? template;
  const title = action === "edit" ? (role ? "编辑职位" : "新建职位")
    : { save_as_template: "另存为模板", publish: "更新来源模板", restore: "从模板恢复", delete: "删除职位？" }[action];
  const choose = (next: typeof action) => { setError(""); setAction(next); };
  async function save(edit: AgentRoleEdit) {
    if (busy) return;
    setBusy(true);
    setError("");
    try {
      await onSave(edit);
    } catch (failure) {
      setError(String(failure));
    } finally {
      setBusy(false);
    }
  }
  function confirm() {
    if (!role) return;
    const version = versionOf(role);
    if (action === "save_as_template" && templateName.trim()) void save({ action, version, template_name: templateName });
    if (action === "delete") void save({ action, version });
    if ((action === "restore" || action === "publish") && source) void save({ action, version, template: versionOf(source) });
  }
  return <Modal title={title} wide={action === "edit" || action === "restore" || action === "publish"} onClose={() => { if (!busy) { if (action === "edit") onClose(); else choose("edit"); } }}>
    {error && <Notice tone="error">{error}</Notice>}
    {action === "edit" ? <form className="agent-role-form" onSubmit={event => {
      event.preventDefault();
      if (!input.name.trim()) return;
      void save(role ? { action: "update", version: versionOf(role), input }
        : { action: "create", input, template: template ? versionOf(template) : null });
    }}>
      {source && <p className="muted small">来源模板 · {source.template_name}</p>}
      <RoleFields value={input} disabled={busy} onChange={setInput} />
      {role && <div className="agent-editor-actions">
        {source && <>
          <button type="button" className="btn ghost small" disabled={busy} onClick={() => choose("publish")}>更新来源模板</button>
          <button type="button" className="btn ghost icon-button small" disabled={busy} aria-label="从模板恢复" title="从模板恢复"
            onClick={() => choose("restore")}><Icon name="undo" /></button>
        </>}
        <button type="button" className="btn ghost small" disabled={busy} onClick={() => choose("save_as_template")}>另存为模板</button>
        <button type="button" className="btn ghost icon-button small danger" disabled={busy} aria-label="删除职位" title="删除职位"
          onClick={() => choose("delete")}><Icon name="trash" /></button>
      </div>}
      <DialogActions>
        <button type="button" className="btn" disabled={busy} onClick={onClose}>取消</button>
        <button type="submit" className="btn primary" disabled={busy || !input.name.trim()}>保存职位</button>
      </DialogActions>
    </form> : <>
      {action === "save_as_template" && <div className="agent-role-form">
        <p>以当前已保存的职位内容创建模板，并关联到此职位。</p>
        <label className="label bold" htmlFor={id}>模板名称</label>
        <input type="text" className="input" id={id} value={templateName} disabled={busy} autoFocus onChange={event => setTemplateName(event.target.value)} />
      </div>}
      {action === "delete" && <p>删除「{role?.name}」会将它从此智能体的职位列表移除。</p>}
      {role && source && (action === "restore" || action === "publish") && <>
        <p>{action === "restore" ? "将模板的简介和提示词应用到此职位，保留职位名称。" : "用当前已保存的职位内容更新模板简介和提示词。其他职位保留现有内容。"}</p>
        <ContentPreview current={action === "restore" ? role : source} next={action === "restore" ? source : role} />
      </>}
      <DialogActions>
        <button className="btn" disabled={busy} onClick={() => choose("edit")}>取消</button>
        <button className={action === "delete" ? "btn danger" : "btn primary"} disabled={busy || (action === "save_as_template" && !templateName.trim())}
          onClick={confirm}>{action === "delete" ? "确认删除职位" : "确认"}</button>
      </DialogActions>
    </>}
  </Modal>;
}
