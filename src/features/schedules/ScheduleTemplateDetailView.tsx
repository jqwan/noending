import { useState } from "react";
import { api } from "../../api";
import { invalidateTargets } from "../../app/removedTargets";
import { ActionDialog, ReadFailure } from "../../components/ActionDialog";
import { Field } from "../../components/common";
import { DetailLayout, DetailPanelProvider } from "../../components/DetailLayout";
import { DetailContent, DetailFields, DetailIdentifiers, DetailLoading, DetailSection } from "../../components/DetailSection";
import EmptyState from "../../components/EmptyState";
import Icon from "../../components/Icon";
import { useResourceRead } from "../../hooks/useResourceRead";
import PageHeader from "../../layout/PageHeader";
import type { ScheduleTemplate } from "../../types";
import { ConfirmAction, frequencyLabel, frequencyOptions, ScheduleForm } from "./ScheduleForm";
import { scheduleTemplates } from "./resources";

type Dialog = { mode: "edit" | "delete"; template: ScheduleTemplate };
const titles = {
  edit: "编辑指令模板",
  delete: "删除指令模板",
};

export default function ScheduleTemplateDetailView({ templateId, initialTitle }: {
  templateId: string;
  initialTitle?: string;
}) {
  const { value, error, retry } = useResourceRead(scheduleTemplates, "catalog");
  const template = value?.find(row => row.id === templateId);
  const [dialog, setDialog] = useState<Dialog | null>(null);
  const definition = template?.definition;
  const updateCatalog = (rows: ScheduleTemplate[]) => {
    scheduleTemplates.set("catalog", rows);
    void scheduleTemplates.refresh("catalog").catch(retry);
  };

  return (
    <DetailPanelProvider kind="schedule-template">
      <div className="main detail-page">
        <PageHeader title={definition?.name ?? initialTitle ?? "指令模板"} icon={<Icon name="clock" />}
          actions={template && <>
            <button type="button" className="btn ghost icon-button" aria-label={titles.edit} title={titles.edit}
              onClick={() => setDialog({ mode: "edit", template })}><Icon name="edit" /></button>
            <button type="button" className="btn ghost icon-button danger" aria-label={titles.delete} title={titles.delete}
              onClick={() => setDialog({ mode: "delete", template })}><Icon name="trash" /></button>
          </>}
        />
        {error && <ReadFailure message={error} retry={retry} />}
        {!value && !error && <DetailLoading>正在读取指令模板…</DetailLoading>}
        {value && !template && <EmptyState title="此指令模板已移除" />}
        {template && <DetailLayout panel={<>
          <DetailSection sectionId="properties" label="模板属性" title={<><Icon name="info" />属性</>}>
            <DetailFields>
              {template.shortcut && <Field label="技能名称" copyValue={template.shortcut}>
                <span className="mono">{template.shortcut}</span>
              </Field>}
              <Field label="触发方式">{frequencyOptions.find(option => option.value === template.definition.frequency?.kind)?.label ?? "手动触发"}</Field>
              {template.definition.frequency && <Field label="触发规则">{frequencyLabel(template.definition.frequency)}</Field>}
              {template.definition.frequency?.kind === "custom" && <Field label="开始时间">
                {new Date(template.definition.frequency.start * 1000).toLocaleString()}
              </Field>}
            </DetailFields>
          </DetailSection>
          <DetailIdentifiers>
            <Field label="模板 ID" copyValue={template.id} copyTitle="复制模板 ID"><span className="mono">{template.id}</span></Field>
          </DetailIdentifiers>
        </>}>
          <DetailSection sectionId="prompt" label="投递提示词" title={<><Icon name="file" />投递提示词</>}>
            <DetailContent label="模板提示词内容"><p className="detail-description">{template.definition.description}</p></DetailContent>
          </DetailSection>
        </DetailLayout>}
        {dialog && <ActionDialog title={titles[dialog.mode]} onClose={() => setDialog(null)}>
          {({ busy, onCancel, run }) => {
            const { id, definition } = dialog.template;
            if (dialog.mode === "edit") {
              return <ScheduleForm initial={definition} busy={busy} onCancel={onCancel} onSave={updated => run(async () => {
                await api.saveScheduleTemplate(id, updated);
                updateCatalog((scheduleTemplates.get("catalog") ?? []).map(row => row.id === id ? { ...row, definition: updated } : row));
              })} />;
            }
            return <ConfirmAction busy={busy} onCancel={onCancel} label="确认删除模板" danger
              onConfirm={() => run(async () => {
                await api.deleteScheduleTemplate(id);
                updateCatalog((scheduleTemplates.get("catalog") ?? []).filter(row => row.id !== id));
                invalidateTargets({ scheduleTemplateIds: [id], replacement: { view: "templates", tab: "schedule-templates" } });
              })}>
              删除「{definition.name}」？运行工具中的快捷入口将移除，已添加到会话的指令会保留。
            </ConfirmAction>;
          }}
        </ActionDialog>}
      </div>
    </DetailPanelProvider>
  );
}
