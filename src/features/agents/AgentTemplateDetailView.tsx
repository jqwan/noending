import { useState } from "react";
import { api } from "../../api";
import { invalidateTargets } from "../../app/removedTargets";
import { ActionDialog, ReadFailure } from "../../components/ActionDialog";
import { Field } from "../../components/common";
import { DetailLayout, DetailPanelProvider } from "../../components/DetailLayout";
import { DetailFields, DetailIdentifiers, DetailLoading, DetailSection } from "../../components/DetailSection";
import EmptyState from "../../components/EmptyState";
import Icon from "../../components/Icon";
import { useResourceRead } from "../../hooks/useResourceRead";
import PageHeader from "../../layout/PageHeader";
import type { AgentTemplate } from "../../types";
import { ConfirmAction } from "../schedules/ScheduleForm";
import AgentTemplateForm from "./AgentTemplateForm";
import { agentDocuments, agentTemplateCatalog, changeAgentTemplateCatalog } from "./agentTemplates";
import { AgentMarkdown } from "./ProjectAgentSection";

export default function AgentTemplateDetailView({ templateId, initialTitle }: {
  templateId: string;
  initialTitle?: string;
}) {
  const { value, error, retry } = useResourceRead(agentTemplateCatalog, "catalog");
  const template = value?.templates.find(item => item.id === templateId);
  const [dialog, setDialog] = useState<{ mode: "edit" | "delete"; template: AgentTemplate } | null>(null);

  return <DetailPanelProvider kind="agent-template">
    <div className="main detail-page">
      <PageHeader title={template?.name ?? initialTitle ?? "智能体模板"} icon={<Icon name="spark" />}
        actions={template && <>
          <button type="button" className="btn ghost icon-button" aria-label="编辑智能体模板" title="编辑智能体模板"
            onClick={() => setDialog({ mode: "edit", template })}><Icon name="edit" /></button>
          <button type="button" className="btn ghost icon-button danger" aria-label="删除智能体模板" title="删除智能体模板"
            onClick={() => setDialog({ mode: "delete", template })}><Icon name="trash" /></button>
        </>}
      />
      {error && <ReadFailure message={error} retry={retry} />}
      {!value && !error && <DetailLoading>正在读取智能体模板…</DetailLoading>}
      {value && !template && <EmptyState title="无法找到此智能体模板" />}
      {template && <DetailLayout panel={<>
        <DetailSection sectionId="properties" label="模板属性" title={<><Icon name="info" />属性</>}>
          <DetailFields>
            <Field label="职业专长">{template.documents.specialty || "未填写"}</Field>
          </DetailFields>
        </DetailSection>
        <DetailIdentifiers>
          <Field label="模板 ID" copyValue={template.id} copyTitle="复制模板 ID"><span className="mono">{template.id}</span></Field>
        </DetailIdentifiers>
      </>}>
        {agentDocuments.map(({ file, filename }) => (
          <DetailSection key={file} sectionId={file} label={filename} title={<><Icon name="file" />{filename}</>}>
            {template.documents[file]?.trim()
              ? <AgentMarkdown label={`${filename} 内容`} content={template.documents[file]} />
              : <p className="detail-empty">未填写</p>}
          </DetailSection>
        ))}
      </DetailLayout>}
      {dialog && <ActionDialog wide={dialog.mode === "edit"}
        title={dialog.mode === "edit" ? "编辑智能体模板" : "删除智能体模板"} onClose={() => setDialog(null)}>
        {({ busy, onCancel, run }) => {
          const { id, revision, name } = dialog.template;
          const version = { id, revision };
          if (dialog.mode === "edit") return <AgentTemplateForm initial={dialog.template} busy={busy} onCancel={onCancel}
            onSave={input => run(async () => {
              const saved = await api.saveAgentTemplate(input, version);
              changeAgentTemplateCatalog(id, saved);
            })} />;
          return <ConfirmAction busy={busy} onCancel={onCancel} label="确认删除模板" danger onConfirm={() => run(async () => {
            await api.deleteAgentTemplate(version);
            changeAgentTemplateCatalog(id);
            invalidateTargets({ agentTemplateIds: [id], replacement: { view: "team-roles", tab: "agent-templates" } });
          })}>删除「{name}」？已经写入智能体的文档会保留。</ConfirmAction>;
        }}
      </ActionDialog>}
    </div>
  </DetailPanelProvider>;
}
