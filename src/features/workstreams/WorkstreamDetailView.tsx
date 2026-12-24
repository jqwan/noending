import ArchiveTaskDialog from "./ArchiveTaskDialog";
import { TaskInfo } from "./TaskOverview";
import { useTaskWrite, type Overview } from "./taskSpace";
import { clearWorkstreamCardsCache } from "./useWorkstreamCards";
import PageActionMenu from "../../components/PageActionMenu";
import { PopupMenuItem } from "../../components/PopupMenu";
import TaskAction, { type Intent } from "./TaskAction";
import { DetailPanelProvider } from "../../components/DetailLayout";
import { DetailList, DetailListRow, DetailSection } from "../../components/DetailSection";
import DialogActions from "../../components/DialogActions";
import { useState } from "react";
import "./workstreams.css";
import { api } from "../../api";

import PageHeader from "../../layout/PageHeader";
import Icon from "../../components/Icon";
import { Modal } from "../../components/common";
import { DeviceMark } from "../workspaces/linked";
import { projectLabel } from "./taskPeers";
import WorkstreamFormModal from "./WorkstreamFormModal";
import ProjectPickerModal from "../projects/ProjectPickerModal";
import type { Route } from "../../app/routes";
import TaskFlow from "./TaskFlow";
import { useOverview } from "./taskSpace";
import { ReadFailure } from "../../components/ActionDialog";


export default function WorkstreamDetailView({
  workstreamId,
  initialTitle,
  itemId, dispatchId,
  navigate,

}: {
  workstreamId: string;
  initialTitle?: string;
  itemId?:string; dispatchId?:string;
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
    finally { setBusy(false); setConfirmPurge(false); }
  }
  if (!task) return <div className="main detail-page">
    <PageHeader title={initialTitle ?? "任务"} icon={<Icon name="tasks"/>}/>
    {error && <ReadFailure message={error} retry={refresh}/>}
  </div>;
  const archived = task.visibility === "archived";
  const editable = !archived && task.can_manage && !["completed","cancelled"].includes(task.status);
  const projectRows = task.projects;
  const internal = projectRows.some(p => p.is_agent);
  const restore = () => change(()=>write({kind:"task_update",version:task.version,visibility:"normal"}));
  const purge = () => change(()=>api.deleteWorkstreamPermanently(workstreamId));
  return <DetailPanelProvider kind="task" temporaryDrawer><div className="main detail-page task-detail">
      <PageHeader
        title={task.title} icon={<Icon name="tasks" />}
        actions={task.can_manage &&
          <>
            {editable && <button type="button" className="btn ghost icon-button" title="编辑任务"
              aria-label="编辑任务" onClick={() => setEditor(task)}><Icon name="edit" /></button>}
            <PageActionMenu busy={busy}>
              {!archived && <PopupMenuItem role="menuitem" onClick={() => setIntent({type:"configure",task})}>
                <Icon name="settings" />设置任务
              </PopupMenuItem>}
              {!archived && <PopupMenuItem role="menuitem" onClick={() => setIntent({type:"transfer",task})}>
                <Icon name="chat" />{task.lead_session_id ? "交接任务" : "指定负责会话"}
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
        info={<TaskInfo task={task} openLead={sessionId => navigate({ view: "session", sessionId })}>
          {(editable || projectRows.length > 0) && <DetailSection sectionId="projects" label="关联项目" title={<>
                <Icon name={internal ? "spark" : "project"} />
                <span>关联项目（{projectRows.length}）</span>
              </>} actions={<>{editable && !internal && (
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
            {projectRows.length > 0 && <DetailList label="关联项目列表">
              {projectRows.map(p => {
                const { name, workspace } = projectLabel(p);
                return <DetailListRow key={p.id} icon={workspace ? <DeviceMark name={workspace} /> : <Icon name={p.is_agent ? "spark" : "project"} />}
                  title={name} titleHint={workspace ? name + " · " + p.id : name}
                  onOpen={workspace ? undefined : () => navigate({ view: "project", projectId: p.id, initialTitle: name, ...(p.is_agent && { fromAgents: true }) })} />;
              })}
            </DetailList>}
          </DetailSection>}
        </TaskInfo>}>

        {error && <ReadFailure message={error} retry={refresh}/>}
      </TaskFlow>
      {intent && <TaskAction intent={intent} onClose={()=>setIntent(undefined)}/>}
      {picker && <ProjectPickerModal initialProjects={picker.projects} initialSelectedIds={picker.projects.map(p=>p.id)} onClose={()=>setPicker(undefined)}
        onConfirm={async ids=>{await write({kind:"task_update",version:picker.version,project_ids:ids});setPicker(undefined);}}/>}
      {editor && <WorkstreamFormModal workstream={editor} projects={editor.projects} onClose={()=>setEditor(undefined)}/>}
      {archive && <ArchiveTaskDialog task={archive} onClose={() => setArchive(undefined)} />}

      {confirmPurge && (
        <Modal title="永久删除这项任务？" onClose={() => { if (!busy) setConfirmPurge(false); }}>
          <div className="badge warn" style={{ display: "inline-block", marginBottom: 10 }}>不可撤销</div>
          <p style={{ margin: "0 0 12px", maxWidth: "72ch" }}>
            确定要永久删除 <b>{task.title}</b> 吗？任务本身、项目关联、事项、活动记录、调度记录会被删除，会话及其历史会保留。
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
