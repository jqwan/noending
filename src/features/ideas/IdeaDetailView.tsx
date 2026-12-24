import { useState } from "react";
import { invalidateTargets, removedTargets } from "../../app/removedTargets";
import type { Route } from "../../app/routes";
import { ReadFailure } from "../../components/ActionDialog";
import { Field, useRefreshSignal } from "../../components/common";
import { DetailLayout, DetailPanelProvider } from "../../components/DetailLayout";
import { DetailContent, DetailFields, DetailIdentifiers, DetailLoading, DetailSection } from "../../components/DetailSection";
import EmptyState from "../../components/EmptyState";
import Icon from "../../components/Icon";
import { useResourceRead } from "../../hooks/useResourceRead";
import PageHeader from "../../layout/PageHeader";
import type { Idea } from "../../types";
import { formatDateTime } from "../sessions/sessionDisplay";
import { DeleteIdea, IdeaEditor, IdeaMarkdown } from "./IdeaDialogs";
import { ideasResource, sourceLabel, updateIdeaCatalog } from "./resources";

type Navigate = (route: Route) => void;

function IdeaProperties({ idea, navigate }: { idea: Idea; navigate: Navigate }) {
  const { project_id: project, project_name: name, source_session_id: source } = idea;
  return <>
    <DetailSection sectionId="properties" label="想法属性" title={<><Icon name="info" />属性</>}>
      <DetailFields>
        <Field label="关联项目">
          {!project ? "无项目" : !name || removedTargets.projects.has(project) ? "项目已移除" : (
            <button type="button" className="link" title={name}
              onClick={() => navigate({ view: "project", projectId: project, initialTitle: name })}>{name}</button>
          )}
        </Field>
        <Field label={source ? "来源会话" : "来源"}>
          {!source ? "用户" : idea.source_missing || removedTargets.sessions.has(source) ? "会话已移除" : (
            <button type="button" className="link" title={source} onClick={() => navigate({ view: "session", sessionId: source })}>
              {sourceLabel(idea)} · <span className="mono">{source.slice(0, 8)}</span>
            </button>
          )}
        </Field>
        <Field label="创建时间"><time dateTime={idea.created_at}>{formatDateTime(idea.created_at)}</time></Field>
        <Field label="更新时间"><time dateTime={idea.updated_at}>{formatDateTime(idea.updated_at)}</time></Field>
      </DetailFields>
    </DetailSection>
    <DetailIdentifiers>
      <Field label="想法 ID" copyValue={idea.id} copyTitle="复制想法 ID"><span className="mono">{idea.id}</span></Field>
      {source && <Field label="来源会话 ID" copyValue={source} copyTitle="复制来源会话 ID"><span className="mono">{source}</span></Field>}
    </DetailIdentifiers>
  </>;
}

export default function IdeaDetailView({ ideaId, initialTitle, navigate }: {
  ideaId: string;
  initialTitle?: string;
  navigate: Navigate;
}) {
  const { value, error, retry } = useResourceRead(ideasResource, "catalog");
  useRefreshSignal(retry);
  const idea = value?.find(item => item.id === ideaId);
  const [dialog, setDialog] = useState<{ mode: "edit" | "delete"; idea: Idea } | null>(null);
  const close = () => setDialog(null);

  function deleted(id: string) {
    ideasResource.set("catalog", (ideasResource.get("catalog") ?? []).filter(item => item.id !== id));
    invalidateTargets({ ideaIds: [id], replacement: { view: "templates", tab: "ideas" } });
  }

  return <DetailPanelProvider kind="idea">
    <div className="main detail-page">
      <PageHeader title={idea?.title ?? initialTitle ?? "想法"} icon={<Icon name="bulb" />}
        actions={idea && <>
          <button type="button" className="btn ghost icon-button" aria-label="编辑想法" title="编辑想法"
            onClick={() => setDialog({ mode: "edit", idea })}><Icon name="edit" /></button>
          <button type="button" className="btn ghost icon-button danger" aria-label="删除想法" title="删除想法"
            onClick={() => setDialog({ mode: "delete", idea })}><Icon name="trash" /></button>
        </>} />
      {error && <ReadFailure message={error} retry={retry} />}
      {!value && !error && <DetailLoading>正在读取想法…</DetailLoading>}
      {value && !idea && <EmptyState title="此想法已移除" />}
      {idea && <DetailLayout panel={<IdeaProperties idea={idea} navigate={navigate} />}>
        <DetailSection sectionId="body" label="正文" title={<><Icon name="file" />正文</>}>
          {idea.body.trim()
            ? <DetailContent label="想法正文" className="md-body idea-body"><IdeaMarkdown body={idea.body} /></DetailContent>
            : <p className="detail-empty">暂无正文</p>}
        </DetailSection>
      </DetailLayout>}
      {dialog?.mode === "edit" && <IdeaEditor initial={dialog.idea} latest={idea} onClose={close} onSaved={updateIdeaCatalog} />}
      {dialog?.mode === "delete" && <DeleteIdea idea={dialog.idea} latest={idea} onClose={close} onDeleted={deleted} />}
    </div>
  </DetailPanelProvider>;
}
