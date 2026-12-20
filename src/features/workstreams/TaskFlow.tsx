import { useState, type ReactNode } from "react";
import { taskDate } from "../../taskDate";
import type { Route } from "../../app/routes";
import { ReadFailure } from "../../components/ActionDialog";
import { Field, Modal, timeAgo } from "../../components/common";
import { DetailContent, DetailFields, DetailList, DetailListRow, DetailSection } from "../../components/DetailSection";
import Icon from "../../components/Icon";
import { showToast } from "../../components/Toast";
import TaskItems, { itemByline, ItemStatus } from "./TaskItems";
import TaskAction, { Activities, actions, type ActionName } from "./TaskAction";
import { priorityLabels, taskStatus, useSpaceQuery, useTaskWrite, type DocumentPage, type FlowItem, type OpenDoc, type Overview } from "./taskSpace";

export default function TaskFlow({ id, task, archived, navigate, openDoc, children }: {
  id: string; task?: Overview; archived: boolean; navigate: (route: Route) => void; openDoc: OpenDoc; children: ReactNode;
}) {
  const [selectedId, select] = useState("");
  const item = task?.items.find(row => row.id === selectedId);
  const [dialog, setDialog] = useState<{kind: ActionName; item?: FlowItem; task: Overview}>();
  const [showAll, setShowAll] = useState(false);
  const [history, setHistory] = useState(false);
  const [pinBusy, setPinBusy] = useState(false);
  const write = useTaskWrite(id);
  const [status, setStatus] = useState("all");
  const active = task?.items.filter(row => status !== "all" ? row.status === status
    : row.pinned || row.invitee_id || !["pending","completed","cancelled"].includes(row.status)) ?? [];
  const closed = task?.status === "cancelled" || task?.status === "completed";
  const locked = archived || closed;
  const n = task?.counts;
  const openAction = (kind: ActionName, row?: FlowItem) => task && setDialog({kind, item:row, task});
  const pin = async (row: FlowItem) => {
    setPinBusy(true);
    try { await write({kind:"pin",item_id:row.id,pinned:!row.pinned,revision:row.revision}); }
    catch (error) { showToast(String(error)); }
    finally { setPinBusy(false); }
  };
  return <>
    {task && n && <DetailSection sectionId="flow" label="当前动态" title={<><Icon name="pulse"/>当前动态</>} actions={<>
      {!locked && <button className="btn ghost small" onClick={() => openAction("decision")}>记录决策</button>}
      {!archived && <button className="btn ghost icon-button small" title="设置任务" aria-label="设置任务" onClick={() => openAction("configure")}><Icon name="settings"/></button>}
      <button className="btn ghost icon-button small" title="活动记录" aria-label="活动记录" onClick={() => setHistory(true)}><Icon name="clock"/></button>
    </>}>
      <div className="flow-meta">
        <span className={"badge " + (task.status === "active" ? "accent" : task.status === "completed" ? "success" : "")}>{taskStatus[task.status]}</span>
        {task.priority !== "normal" && <span className={task.priority === "urgent" ? "flow-urgent" : ""}>{priorityLabels[task.priority]}优先级</span>}
        {task.due_at && <span>{taskDate(task.due_at)} 截止</span>}
        {n.total > 0 && <><progress max={n.total} value={n.completed} aria-label="事项完成进度"/><span>{n.completed} / {n.total} 完成</span></>}
        {(["blocked","review"] as const).map(key => <button type="button" key={key}
          className={"btn small ghost flow-quick " + (key === "blocked" && n.blocked ? "flow-warn" : "")}
          aria-pressed={status === key} onClick={() => {setStatus(status === key ? "all" : key); setShowAll(false);}}>
          {key === "blocked" ? "受阻" : "待验收"} {n[key]}
        </button>)}
      </div>
      {task.lead_session_id && <div className="flow-meta"><span>负责会话</span>
        <button className="btn ghost small" title={task.lead_session_id}
          onClick={() => navigate({view:"session",sessionId:task.lead_session_id!})}>
          <Icon name="chat"/><span className="truncate">{task.lead_session_label || task.lead_session_id}</span>
        </button>
      </div>}
      {task.lead_unavailable && !archived && <span className="flow-warn small">负责会话已失效，请在任务设置中重新选择。</span>}
      {!active.length && status !== "all" && <span className="detail-empty">没有符合条件的事项</span>}
      {active.length > 0 && <DetailList label="当前动态列表" compact>
        {(showAll ? active : active.slice(0,4)).map(row => <DetailListRow key={row.id} icon={row.pinned && <Icon name="pin"/>}
          title={row.title} description={<span className="flow-cut">{itemByline(row)}</span>}
          meta={<ItemStatus item={row}/>} onOpen={() => select(row.id)} openLabel={"查看动态：" + row.title}/>)}
      </DetailList>}
      {active.length > 4 && <button className="btn small ghost" onClick={() => setShowAll(v => !v)}>{showAll ? "收起动态" : "查看全部 " + active.length + " 项动态"}</button>}
    </DetailSection>}
    {children}
    <TaskItems taskId={id} task={task} statusFilter={status} onStatus={setStatus} onOpen={select} archived={locked} />
    {task && history && <Modal title="活动记录" wide onClose={() => setHistory(false)}><Activities task={task} openDoc={openDoc}/></Modal>}
    {task && item && <Modal title={item.title} wide onClose={() => select("")} actions={
      !locked && !["completed","cancelled"].includes(item.status) && <button type="button" disabled={pinBusy} className="btn ghost icon-button"
        title={item.pinned ? "取消置顶" : "置顶事项"} aria-label={item.pinned ? "取消置顶" : "置顶事项"} aria-pressed={item.pinned}
        onClick={() => void pin(item)}><Icon name="pin"/></button>}>
      <div className="flow-fields">
        <div className="flow-meta">
          <ItemStatus item={item}/>
          {item.executor_id && <button className="btn ghost small" onClick={() => navigate({view:"session",sessionId:item.executor_id!})}>
            <Icon name="chat"/>{item.executor_name || item.executor_id}</button>}
          {item.claimed_at && <span title={taskDate(item.claimed_at)}>{timeAgo(item.claimed_at)}接手</span>}
          {item.invitee_id && <span>待 {item.invitee_name || item.invitee_id} 确认接手</span>}
        </div>
        {item.status === "review" && item.submission && <div className="flow-result">
          <b>{item.review ? "新版待验收" : "待验收"} · {item.submission.data.version}</b>
          <div className="flow-wrap">{item.submission.data.text}</div>
          {item.submission.data.evidence && <div className="flow-wrap">证据 · {item.submission.data.evidence}</div>}
          {item.submission.data.document_id && <button className="btn small" onClick={() => openDoc(item.submission!.data.document_id!,item.submission!.data.document_version)}>查看证据 v{item.submission.data.document_version}</button>}
        </div>}
        {item.review && <div className="flow-result">
          <b>{item.status === "review" ? "上次验收" : "最新验收"} · {item.review.data.approved ? "通过" : "退回"} {item.review.data.version}</b>
          <span className="small muted flow-wrap">{item.review.session_name || item.review.session_id || "用户"} · {taskDate(item.review.created_at)}</span>
          <div className="flow-wrap">{item.review.data.text}</div>
          {item.review.data.remaining && <div className="flow-warn flow-wrap">待复测 · {item.review.data.remaining}</div>}
          {item.review.data.evidence && <div className="flow-wrap">证据 · {item.review.data.evidence}</div>}
          {item.review.data.document_id && <button className="btn small" onClick={() => openDoc(item.review!.data.document_id!,item.review!.data.document_version)}>查看证据 v{item.review.data.document_version}</button>}
        </div>}
        {!locked && <div className="flow-buttons">
          {allowed(item, task).map(kind => <button key={kind} type="button" className={"btn small " + (kind === "cancel" ? "ghost danger" : "")}
            onClick={() => openAction(kind,item)}>{actions[kind]}</button>)}
        </div>}
        <DetailFields>
          {item.blocker && <Field label="阻碍"><span className="flow-warn flow-wrap">{item.blocker}</span></Field>}
          {item.status !== "review" && item.progress && <Field label="当前进展"><span className="flow-wrap">{item.progress}</span></Field>}
          {item.next_step && <Field label={item.status === "blocked" ? "恢复条件" : "下一步"}><span className="flow-wrap">{item.next_step}</span></Field>}
          {item.criteria && <Field label="验收标准"><span className="flow-wrap">{item.criteria}</span></Field>}
          {item.description && <Field label="说明"><span className="flow-wrap">{item.description}</span></Field>}
        </DetailFields>
        <RelatedDocuments taskId={id} itemId={item.id} openDoc={openDoc} />
        <b>事项活动</b>
        <DetailContent label="事项活动"><Activities task={task} itemId={item.id} openDoc={openDoc}/></DetailContent>
      </div>
    </Modal>}
    {dialog && !archived && <TaskAction {...dialog} onClose={() => setDialog(undefined)} />}
  </>;
}

function allowed(item: FlowItem, task: Overview) {
  const result: ActionName[] = [];
  if (["completed","cancelled"].includes(item.status)) {
    if (task.status !== "paused") result.push("reopen");
    return result;
  }
  if (task.status !== "paused") {
    if (item.status === "pending") result.push("invite","assign");
    if (item.status === "active") result.push("progress","block","submit","handoff","assign");
    if (item.status === "blocked") result.push("resume","progress","handoff","assign");
    if (item.status === "review" && item.submission) result.push("review","submit");
  } else if (item.executor_id) result.push("progress");
  result.push("criteria","decision");
  if (task.status !== "paused") result.push("cancel");
  return result;
}

function RelatedDocuments({ taskId, itemId, openDoc }: {taskId: string; itemId: string; openDoc: OpenDoc}) {
  const result = useSpaceQuery<DocumentPage>(taskId,{kind:"documents",item_id:itemId});
  if (result.error) return <ReadFailure message={result.error} retry={result.retry}/>;
  if (!result.value?.items.length) return null;
  return <div className="flow-buttons">关联文档 {result.value.items.map(doc =>
    <button key={doc.id} className="btn small ghost" onClick={() => openDoc(doc.id)}><Icon name="file"/>{doc.title}</button>)}</div>;
}
