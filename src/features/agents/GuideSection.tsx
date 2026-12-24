import { useEffect, useState } from "react";
import ReactMarkdown from "react-markdown";
import remarkGfm from "remark-gfm";
import { api } from "../../api";
import TemplatePicker from "../TemplatePicker";
import { Modal } from "../../components/common";
import DialogActions from "../../components/DialogActions";
import CompactPath from "../../components/CompactPath";
import CustomSelect from "../../components/CustomSelect";
import { ReadFailure } from "../../components/ActionDialog";
import { DetailContent, DetailSection } from "../../components/DetailSection";
import Icon from "../../components/Icon";
import Notice from "../../components/Notice";
import { createReadResource } from "../../hooks/readResource";
import { useResourceRead } from "../../hooks/useResourceRead";
import { useViewState } from "../../hooks/useViewState";
import type { AgentTemplateVersion, GuideScope, ProjectAgent } from "../../types";
import { MD_COMPONENTS } from "../sessions/SessionMessage";
import { agentTemplateCatalog } from "./agentTemplates";
import "./agents.css";

const guides = createReadResource((key: string) => api.listGuideFiles(JSON.parse(key)));
type TemplateChoice = { content: string; version: AgentTemplateVersion | null };
type Picker = { path: string; revision: string | null; conflict?: TemplateChoice };
type AgentBinding = {
  profile: ProjectAgent;
  onSaved: (agent: ProjectAgent) => void;
  onRefresh: () => void;
};

export function AgentMarkdown({ content, label }: { content: string; label: string }) {
  return <DetailContent label={label} className="md-body agent-document-body">
    <ReactMarkdown remarkPlugins={[remarkGfm]} components={MD_COMPONENTS}>{content}</ReactMarkdown>
  </DetailContent>;
}

export default function GuideSection({ scope, archived = false, agent }: {
  scope: GuideScope;
  archived?: boolean;
  agent?: AgentBinding;
}) {
  const key = JSON.stringify(scope);
  const { value: files = [], error, retry } = useResourceRead(guides, key);
  const [selected, select] = useViewState(`guide.path.${key}`, "");
  const file = files.find(item => item.path === selected)
    ?? files.find(item => item.state === "current")
    ?? files.find(item => item.state === "missing")
    ?? files[0];
  const label = scope.kind === "tool" ? "全局运行指南" : scope.kind === "agent" ? "AGENTS.md" : "运行指南";

  const current = agent?.profile.agents ?? file;
  const path = file?.path ?? "";
  const filename = file?.filename ?? "AGENTS.md";
  const [picker, setPicker] = useState<Picker | null>(null);
  const [saving, setSaving] = useState(false);
  const [failure, setFailure] = useState("");
  const [notice, setNotice] = useState("");

  // Refresh the preview without moving the revision captured when the picker opened.
  useEffect(() => {
    const refresh = () => {
      if (saving) return;
      retry();
      agent?.onRefresh();
    };
    window.addEventListener("focus", refresh);
    return () => window.removeEventListener("focus", refresh);
  }, [agent?.onRefresh, retry, saving]);

  if (!current && !error) return null;
  const canApply = !archived && file && file.state !== "unavailable" && current?.state !== "unavailable";
  const pickLabel = "选择运行指南模板";

  function closePicker() {
    setPicker(null);
    setFailure("");
  }

  async function apply(mode: "replace" | "append", choice: TemplateChoice) {
    if (!picker || picker.path !== path || !canApply || saving) return;
    setSaving(true);
    setFailure("");
    try {
      const result = await api.applyGuideTemplate(scope, path, picker.revision, mode, choice.version);
      const latest = result.file;
      guides.set(key, files.map(item => item.path === path ? latest : item));
      agent?.onSaved({ agents: latest });
      if (result.status === "conflict") {
        if (picker.conflict) setFailure("确认期间文件再次变化，请重新确认。");
        setPicker({ path, revision: latest.revision, conflict: choice });
        return;
      }
      if (result.status === "unchanged") {
        setNotice(mode === "append" ? "已包含该模板，未重复追加。" : "文件与模板内容相同。");
      }
      closePicker();
    } catch (reason) {
      setFailure(String(reason));
    } finally {
      setSaving(false);
    }
  }

  return (
    <DetailSection sectionId={agent ? "agent-archive-agents" : "guide"} label={label} defaultExpanded={false}
      title={<><Icon name="file" /><span>{label}</span></>}
      status={current?.state === "unavailable" && <span className="badge warn">无法读取</span>}
      actions={({ expand }) => <>
        {file && <button type="button" className="btn ghost icon-button small"
          title="打开指南所在位置" aria-label="打开指南所在位置"
          onClick={() => void api.revealGuideFile(scope, path).catch(reason => {
            expand();
            setFailure(String(reason));
          })}><Icon name="folderOpen" /></button>}
        {canApply && <button type="button" className="btn ghost icon-button small" disabled={saving}
          title={pickLabel} aria-label={pickLabel} onClick={() => {
            expand();
            select(path);
            setFailure("");
            setNotice("");
            setPicker({ path, revision: current.revision });
          }}><Icon name="adopt" /></button>}
      </>}>
      {error && <ReadFailure message={error} retry={retry} />}
      {file && !agent && (files.length > 1 ? (
        <CustomSelect ariaLabel="指南文件" className="guide-file-select" value={path} disabled={saving}
          renderLabel={name => <span className="guide-file-option"><bdi dir="ltr">{name}</bdi></span>}
          options={files.map(item => ({ value: item.path, label: item.path }))}
          onChange={value => { select(value); closePicker(); setNotice(""); }} />
      ) : <div className="guide-file-path small muted" title={path}><CompactPath path={path} /></div>)}
      {failure && !picker && <Notice>{failure}</Notice>}
      {notice && <Notice tone="info" role="status">{notice}</Notice>}
      {current?.content.trim() ? (
        <AgentMarkdown label={`${filename} 内容`} content={current.content} />
      ) : current && current.state !== "unavailable" && (
        <p className="detail-empty">{current.state === "missing" ? "尚未创建运行指南。" : "尚未填写运行指南。"}</p>
      )}
      {picker?.path === path && canApply && (picker.conflict ? (
        <Modal title="文件已变化" onClose={closePicker} closeDisabled={saving}>
          <p>{filename} 已在外部修改，仍要用所选模板替换最新内容吗？</p>
          {failure && <Notice>{failure}</Notice>}
          <DialogActions>
            <button type="button" className="btn" disabled={saving} onClick={closePicker}>取消</button>
            <button type="button" className="btn primary" disabled={saving}
              onClick={() => picker.conflict && void apply("replace", picker.conflict)}>确认替换</button>
          </DialogActions>
        </Modal>
      ) : (
        <GuideTemplatePicker preset={file.preset} onClose={closePicker} busy={saving}
          failure={failure} onApply={apply} />
      ))}
    </DetailSection>
  );
}

type PickerProps = { onClose: () => void } & (
  | { allowDefault: true; onFill: (content: string) => void }
  | { allowDefault?: false; preset: string | null; busy: boolean; failure: string;
      onApply: (mode: "replace" | "append", choice: TemplateChoice) => void }
);

export function GuideTemplatePicker(props: PickerProps) {
  const { value, error, retry } = useResourceRead(agentTemplateCatalog, "catalog");
  const preset = props.allowDefault ? null : props.preset;
  const normalized = (content: string) => content.trim().replace(/\r\n/g, "\n");
  const rows = value?.templates.flatMap(({ id, name, revision, documents }) => {
    const content = documents.agents ?? "";
    if ((!props.allowDefault && !content.trim()) || (preset && normalized(content) === normalized(preset))) return [];
    return [{ id, name, content, draft: { content, version: { id, revision } } }];
  });
  const choices = preset ? [
    { id: "preset", name: "预置指南", content: preset, draft: { content: preset, version: null } }, ...(rows ?? []),
  ] : rows;
  return <TemplatePicker<TemplateChoice> label="运行指南模板" icon="file" rows={choices} error={error} retry={retry}
    preview={({ content }) => content.trim()
      ? <AgentMarkdown label="运行指南预览" content={content} />
      : <p className="detail-empty">使用默认运行指南</p>}
    onClose={props.onClose}
    {...(props.allowDefault ? { onFill: (choice: TemplateChoice) => props.onFill(choice.content) } : {
      busy: props.busy,
      feedback: props.failure && <Notice>{props.failure}</Notice>,
      actions: (choice?: TemplateChoice) => <>
        <button type="button" className="btn" disabled={!choice || props.busy}
          onClick={() => choice && props.onApply("replace", choice)}>替换</button>
        <button type="button" className="btn primary" disabled={!choice || props.busy}
          onClick={() => choice && props.onApply("append", choice)}>追加</button>
      </>,
    })} />;
}
