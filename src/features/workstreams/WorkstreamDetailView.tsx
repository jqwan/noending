import TaskSummary from "./TaskSummary";
import { useTaskWrite, type Overview } from "./taskSpace";
import { clearWorkstreamCardsCache } from "./useWorkstreamCards";
import PageActionMenu from "../../components/PageActionMenu";
import { PopupMenuItem } from "../../components/PopupMenu";
import TaskAction, { type Intent } from "./TaskAction";
import { DetailPanelProvider } from "../../components/DetailLayout";
import { DetailContent, DetailFields, DetailIdentifiers, DetailList, DetailListRow, DetailSection } from "../../components/DetailSection";
import DialogActions from "../../components/DialogActions";
import { useState } from "react";
import "./workstreams.css";
import { api } from "../../api";

import PageHeader from "../../layout/PageHeader";
import Icon from "../../components/Icon";
import { timeAgo } from "../../components/common";
import { Modal, Field } from "../../components/common";
import { DeviceMark } from "../workspaces/linked";
import { projectLabel } from "./taskPeers";
import WorkstreamFormModal from "./WorkstreamFormModal";
import ProjectPickerModal from "../projects/ProjectPickerModal";
import type { Route, WorkstreamEntry } from "../../app/routes";
import TaskFlow from "./TaskFlow";
import TaskDocuments from "./TaskDocuments";
import { useOverview } from "./taskSpace";
import { ReadFailure } from "../../components/ActionDialog";
import TaskSubpageTabs from "./TaskSubpageTabs";


export default function WorkstreamDetailView({
  workstreamId,
  initialTitle,
  entry, itemId, dispatchId,
  navigate,

}: {
  workstreamId: string;
  initialTitle?: string;
  entry?: WorkstreamEntry; itemId?:string; dispatchId?:string;
  navigate: (r: Route) => void;
  goBack: (fallback?: Route) => void;
}) {

  const {data:task,error,refresh} = useOverview(workstreamId);
  const write = useTaskWrite(workstreamId);
  const [intent,setIntent] = useState<Intent>();
  const [editor,setEditor] = useState<Overview>();
  const [picker,setPicker] = useState<Overview>();
  const [archive,setArchive] = useState<Overview>();
  const [confirmPurge,setConfirmPurge] = useState(false);
  const [busy,setBusy] = useState(false);
  const [actionError,setActionError] = useState("");
  async function change(op:()=>Promise<unknown>) {
    if (busy) return;
    setBusy(true);
    setActionError("");
    try {
      await op();
      clearWorkstreamCardsCache();
    } catch(e) { setActionError(String(e)); }
    finally { setBusy(false); setArchive(undefined); setConfirmPurge(false); }
  }
  if (!task) return <div className="main detail-page">
    <PageHeader title={initialTitle ?? "任务"} icon={<Icon name="tasks"/>}/>
    {error && <ReadFailure message={error} retry={refresh}/>}
  </div>;
  const workstream = task;
  const archived = task.visibility === "archived";
  const editable = !archived && task.can_manage && !["completed","cancelled"].includes(task.status);
  const projectRows = task.projects;
  const restore = () => change(()=>write({kind:"task_update",version:task.version,visibility:"normal"}));
  const purge = () => change(()=>api.deleteWorkstreamPermanently(workstreamId));
  const archiveTask = () => archive && change(()=>write({kind:"task_update",version:archive.version,visibility:"archived"}));
  return <DetailPanelProvider kind="task" temporaryDrawer><div className="main detail-page task-detail">
      <PageHeader
        title={workstream.title} icon={<Icon name="tasks" />}
        navigation={<TaskSubpageTabs
              workstreamId={workstream.id}
              entry={entry}
              initialTitle={workstream.title}
              navigate={navigate}
            />}
        actions={task.can_manage &&
          <>
            <PageActionMenu busy={busy}>
              {editable && <PopupMenuItem role="menuitem" onClick={() => setEditor(task)}>
                <Icon name="edit" />编辑任务
              </PopupMenuItem>}
              {!archived && <PopupMenuItem role="menuitem" onClick={() => setIntent({type:"configure",task})}>
                <Icon name="settings" />设置任务
              </PopupMenuItem>}
              {!archived && <PopupMenuItem role="menuitem" onClick={() => setIntent({type:"transfer",task})}>
                <Icon name="chat" />{task.lead_session_id ? "变更负责会话" : "指定负责人"}
              </PopupMenuItem>}
              {!archived ? (
                <PopupMenuItem role="menuitem" title="归档任务并撤销待发调度" onClick={() => setArchive(task)}>
                  <Icon name="archive" />归档
                </PopupMenuItem>
              ) : <>
                <PopupMenuItem role="menuitem" disabled={busy} onClick={restore}><Icon name="unarchive" />取消归档</PopupMenuItem>
                <PopupMenuItem role="menuitem" className="danger" disabled={busy} onClick={() => setConfirmPurge(true)}>
                  <Icon name="trash" />永久删除
                </PopupMenuItem>
              </>}
            </PageActionMenu>
          </>
        }
      >
        {actionError && (
          <div className="small" style={{ color: "var(--warning)", marginTop: 6, overflowWrap: "anywhere" }}>
            {actionError}
          </div>
        )}
      </PageHeader>

      <TaskFlow task={task} navigate={navigate} initialItem={itemId} initialDispatch={dispatchId}
        documents={entry === "documents" ? <TaskDocuments task={task} taskId={workstreamId}
          archived={archived || !task.can_edit_documents}/> : null}
        summary={<TaskSummary taskId={workstreamId}/>}
        info={<><DetailSection sectionId="properties" label="任务信息" title={<>
              <Icon name="info" />
              <span>任务信息</span>
            </>}>

            <DetailFields>
            <Field label="负责人">{task.owner_name || task.owner_agent_id || "未指定"}</Field>
            {task.lead_session_id && <Field label="负责会话" copyValue={task.lead_session_id} copyTitle="复制负责会话 ID">
              <button type="button" className="link mono" title={task.lead_session_id} onClick={() =>
                navigate({view:"session",sessionId:task.lead_session_id!})}>{task.lead_session_id.slice(0,8)} · 打开会话</button>
            </Field>}
            <Field label="归档状态"><span className="badge">{archived ? "已归档" : "未归档"}</span></Field>
            <Field label="创建时间">{formatDate(workstream.created_at)}</Field>
            <Field label="最近更新">{timeAgo(task?.updated_at ?? workstream.updated_at)}</Field>
            </DetailFields>
          </DetailSection>
          <DetailSection sectionId="projects" label="关联项目" title={<>
                <Icon name="project" />
                <span>关联项目（{projectRows.length}）</span>
              </>} actions={<>{editable && (
                <button
                  type="button"
                  className="btn ghost icon-button small"
                  title="关联项目"
                  aria-label="关联项目"
                  onClick={() => setPicker(task)}
                >
                  <Icon name="plus" />
                </button>
              )}</>}>

            {projectRows.length === 0 && (
              <div className="detail-empty">
                暂无项目
              </div>
            )}
            <DetailList label="关联项目列表">
              {projectRows.map(p => {
                const { name, workspace } = projectLabel(p);
                return <DetailListRow key={p.id} icon={workspace ? <DeviceMark name={workspace} /> : <Icon name="project" />}
                  title={name} titleHint={workspace ? name + " · " + p.id : name}
                  onOpen={workspace ? undefined : () => navigate({ view: "project", projectId: p.id, initialTitle: name })} />;
              })}
            </DetailList>
          </DetailSection>
          <DetailSection sectionId="description" label="任务描述" title="需求与验收标准" defaultExpanded={false}>
            <DetailContent label="任务描述内容">
              <p className="detail-description">{task.description || "还没有描述。"}</p>
            </DetailContent>
          </DetailSection>
          <DetailIdentifiers>
            <Field label="任务 ID" copyValue={workstream.id} copyTitle="复制任务 ID">
              <div className="mono" style={{ wordBreak: "break-all", userSelect: "all" }}>
                {workstream.id}
              </div>
            </Field>
          </DetailIdentifiers></>}>

        {error && <ReadFailure message={error} retry={refresh}/>}
      </TaskFlow>
      {intent && <TaskAction intent={intent} onClose={()=>setIntent(undefined)}/>}
      {picker && <ProjectPickerModal initialProjects={picker.projects} initialSelectedIds={picker.projects.map(p=>p.id)} onClose={()=>setPicker(undefined)}
        onConfirm={async ids=>{await write({kind:"task_update",version:picker.version,project_ids:ids});setPicker(undefined);}}/>}
      {editor && <WorkstreamFormModal workstream={editor} projects={editor.projects} onClose={()=>setEditor(undefined)}/>}
      {archive && (
        <Modal title="归档" onClose={() => setArchive(undefined)}>
          <p style={{ margin: "0 0 8px", maxWidth: "72ch" }}>
            <b>{workstream.title}</b> 会移至任务页的「已归档」，归档会撤销待发调度。已发出的指令仍可能在执行，请与原会话核实。
          </p>
          <p className="small muted" style={{ marginBottom: 8 }}>
            归档保留项目关联、任务事项和调度历史。
          </p>

          <DialogActions>
            <button className="btn" onClick={() => setArchive(undefined)} disabled={busy}>取消</button>
            <button className="btn primary" onClick={archiveTask} disabled={busy}>
              {busy ? "处理中…" : "归档"}
            </button>
          </DialogActions>
        </Modal>
      )}

      {confirmPurge && (
        <Modal title="永久删除这项任务？" onClose={() => { if (!busy) setConfirmPurge(false); }}>
          <div className="badge warn" style={{ display: "inline-block", marginBottom: 10 }}>不可撤销</div>
          <p style={{ margin: "0 0 12px", maxWidth: "72ch" }}>
            确定要永久删除 <b>{workstream.title}</b> 吗？任务本身、项目关联、事项、活动记录、文档及所有版本、调度记录会被删除，会话及其历史会保留。
          </p>
          <DialogActions>
            <button className="btn" onClick={() => setConfirmPurge(false)} disabled={busy}>取消</button>
            <button className="btn danger" onClick={purge} disabled={busy}>
              {busy ? "删除中…" : "永久删除"}
            </button>
          </DialogActions>
        </Modal>
      )}
    </div></DetailPanelProvider>;
}

/**
 * RFC3339 (UTC) → 本地 YYYY/MM/DD。不用 `toLocaleDateString()`（webview 语言不固定，
 * 格式会漂移），也不用 `slice(0, 10)`（那是 UTC 日期，本地可能已跨天）。
 */
function formatDate(iso: string | null | undefined): string {
  if (!iso) return "—";
  const t = new Date(iso);
  if (Number.isNaN(t.getTime())) return iso;
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${t.getFullYear()}/${pad(t.getMonth() + 1)}/${pad(t.getDate())}`;
}
