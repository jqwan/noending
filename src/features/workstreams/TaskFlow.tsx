import ReconcileQueue from "./ReconcileQueue";
import MailId from "../../components/MailId";
import { useState } from "react";
import type { Route } from "../../app/routes";
import { Modal } from "../../components/common";
import { DetailSection, DetailList, DetailListRow } from "../../components/DetailSection";
import { ReadFailure } from "../../components/ActionDialog";
import CustomSelect from "../../components/CustomSelect";
import Icon from "../../components/Icon";
import { taskDate } from "../../taskDate";
import { deliveries, feedback, needsStopCheck, stopVerified, dispatchStatus, reviewText, itemRank, itemStatus } from "../../taskLabels";
import { unresolved, options, useSpaceQuery, type Overview, type Dispatch, type Activity } from "./taskSpace";
import TaskAction, {type Intent} from "./TaskAction";
import { TaskStats } from "./WorkstreamCard";

type Navigate = (r: Route) => void;
function Round({d,task,navigate,focused}: {d:Dispatch; task:Overview; navigate:Navigate; focused:boolean}) {
  const check = d.delivery==="uncertain" && !stopVerified(d);
  const project = task.projects.find(p => p.id===d.project_id);
  return <li tabIndex={focused ? -1 : undefined} data-dialog-autofocus={focused || undefined}>
    <div className="flow-meta"><b>第 {d.round} 轮</b><span>{dispatchStatus(d)}</span>
      {!unresolved(d) && <span>历史轮次</span>}<time>{taskDate(d.created_at)}</time></div>
    <div className="flow-wrap">来源 · {d.sender_session_id}</div>
    <div className="flow-wrap">目标 · {project?.name || d.project_id || "本工作区"} · {d.target_session_id}</div>
    {d.confirmed_at && <time>确认投递 · {taskDate(d.confirmed_at)}</time>}
    {d.verified_stop && <div className="flow-wrap">核实依据 · {d.verified_stop}</div>}
    {d.reason && <div className="flow-wrap">{d.reason}</div>}
    {check ? <strong className="flow-warn">送达情况不明，请核实原会话，勿重复发送。</strong>
      : !d.active ? null : d.delivery==="failed" || d.delivery==="revoked" ? <span>请由负责会话核实后重新调度</span>
      : d.feedback==="none" && <span>继续等待，尚未收到反馈</span>}
    {d.delivery === "delivered" && !stopVerified(d) &&
      <span className="flow-warn">改派前须由负责会话核实原执行已停止，收到回信也需核实。</span>}
    <button className="btn small" onClick={() => navigate({view:"session",sessionId:d.target_session_id})}>核实原会话</button>
    <details><summary>指令与投递记录</summary>
      {d.message_id && <MailId id={d.message_id} label="原信 ID"/>}
      <div className="flow-wrap">{[d.instruction,d.proof,d.id].filter(Boolean).join("\n")}</div>
    </details>
    {task.reconcile_pending?.filter(r => r.dispatch_id === d.id).map(r =>
      <div className="flow-meta" key={r.message_id}>
        <strong className="flow-warn">回信待核对</strong><time>{taskDate(r.created_at)}</time>
        <MailId id={r.message_id} label="回信 ID" />
      </div>)}
    {d.replies?.map(r => <details key={r.message_id}>
      <summary>{r.late ? "迟到回复" : "原信回复"} · {taskDate(r.created_at)} · {r.body?.slice(0,64)}</summary>
      <div className="flow-wrap">{r.body}</div><MailId id={r.message_id} label="回信 ID"/>
    </details>)}
  </li>;
}

const verbs:Record<string,string> = {task_reviewed:"确认已查阅",task_create:"创建任务",task_update:"更新任务",task_close:"交付任务",task_transfer:"变更负责会话",
  item_create:"创建事项",item_update:"更新事项",item_review:"验收事项",document_save:"保存文档",document_restore:"恢复文档",
  dispatch_create:"创建调度",dispatch_cancel:"结束调度",mailbox_reply:"原信回复",
  dispatch_delivery:"记录投递状态",dispatch_feedback:"关联调度回信"};

function ActivityRow({ event, task }: { event: Activity; task: Overview }) {
  const { actor, kind, data } = event;
  const systemEvent = kind === "dispatch_delivery" || kind === "dispatch_feedback";
  const source = actor ? "会话 · " + actor : systemEvent ? "系统" : "用户";
  const round = data.dispatch_id && task.dispatches.find(d => d.id === data.dispatch_id);
  const item = task.items.find(i => i.id === event.item_id);
  // Show the recorded state, even when this round has since been invalidated.
  const state = kind === "dispatch_delivery" && data.delivery ? deliveries[data.delivery]
    : kind === "dispatch_feedback" && data.feedback ? feedback[data.feedback] : undefined;
  return <li>
    <div className="flow-meta">
      <b>{verbs[kind] || "任务动态"}</b>{item?.title}
      {round && <span>第 {round.round} 轮</span>}
      {state && <span>{state}</span>}
      <time>{taskDate(event.created_at)}</time>
    </div>
    <small className="flow-wrap">{source}</small>
    <div className="flow-wrap">{[data.title,data.progress,data.result_version,data.evidence,data.text].filter(Boolean).join("\n")}</div>
  </li>;
}

function History({task,onClose}: {task:Overview;onClose:()=>void}) {
  const [before,setBefore] = useState<number[]>([]);
  const page = useSpaceQuery<Overview>(task.id,{kind:"task_get",before:before[before.length-1]},undefined,before.length>0);
  const data = before.length ? page.value : task;
  return <Modal title="活动记录" onClose={onClose}>
    {page.error && <ReadFailure message={page.error} retry={page.retry}/>}
    <ul className="flow-log">{data?.activities.map(event =>
      <ActivityRow key={event.id} event={event} task={data} />)}</ul>
    <div className="flow-buttons">
      <button className="btn" disabled={!before.length} onClick={()=>setBefore(before.slice(0,-1))}>上一页</button>
      <button className="btn" disabled={!data?.next_cursor} onClick={()=>setBefore([...before,data!.next_cursor!])}>下一页</button>
    </div>
  </Modal>;
}

export default function TaskFlow({task,navigate,initialItem,initialDispatch}: {
  task: Overview; navigate: Navigate; initialItem?: string; initialDispatch?: string;
}) {
  const [selected,setSelected] = useState({ itemId: initialItem, dispatchId: initialDispatch });
  const select = (itemId?: string, dispatchId?: string) => setSelected({ itemId, dispatchId });
  const [filter,setFilter] = useState("all");
  const [intent,setIntent] = useState<Intent>();
  const [history,setHistory] = useState(false);
  const item = task.items.find(i=>i.id===selected.itemId);
  const manage = task.can_manage && task.visibility==="normal";
  const executing = manage && task.status==="active" && !task.needs_takeover;
  const canClose = executing && !task.reconcile_pending?.length && task.items.some(i=>i.status==="completed") &&
    task.items.every(i=>i.status==="completed" || i.status==="cancelled") && !task.dispatches.some(unresolved);
  const waiting = task.dispatches.filter(d=>unresolved(d) && d.feedback==="none");
  const checks = task.dispatches.filter(d => needsStopCheck(d) ||
    (d.delivery === "uncertain" && !stopVerified(d)));
  const replies = task.dispatches.filter(d=>d.active && d.feedback==="replied");
  const visible = task.items.filter(i=>filter==="all" || i.status===filter ||
    ((filter==="waiting" ? waiting : filter==="replied" ? replies : []).some(d=>d.item_id===i.id))).sort((a,b)=>itemRank(a)-itemRank(b));
  return <>
    <DetailSection sectionId="flow" label="当前进展" title={<><Icon name="pulse"/>当前进展</>}
      actions={<button className="btn ghost small" onClick={()=>setHistory(true)}>活动记录</button>}>
      <div className="flow-fields">
        <div className="flow-meta"><TaskStats card={task}/></div>
        {task.goal && <strong className="flow-wrap">{task.goal}</strong>}
        {task.lead_session_id && <div className="flow-wrap">负责会话 · <button className="link" onClick={() =>
          navigate({view:"session",sessionId:task.lead_session_id!})}>{task.lead_session_id}</button></div>}
        <ReconcileQueue task={task} open={d => select(d.item_id, d.id)} />
        {checks.map(d=><button className="btn small flow-warn" key={d.id} onClick={()=>select(d.item_id,d.id)}>
          {d.delivery === "uncertain" ? "送达待核实" : "须核实原执行已停止"} · {task.items.find(i=>i.id===d.item_id)?.title} · 第 {d.round} 轮
        </button>)}
        {task.blocker && <div className="flow-wrap flow-warn">当前阻碍 · {task.blocker}</div>}
        {task.progress && <div className="flow-wrap">最近进展 · {task.progress}</div>}
        {task.next_step && <div className="flow-wrap">下一步 · {task.next_step}</div>}
        {task.transfer_agent_id && <span className="flow-wrap">待接收移交 · {task.transfer_agent_id}</span>}
        {task.conclusion && <div className="flow-result flow-wrap">交付结论 · {task.conclusion}</div>}
        {manage && <div className="flow-buttons">
          <button className="btn small" onClick={()=>setIntent({type:"transfer",task})}>{task.owner_agent_id ? "变更负责会话" : "指定负责人"}</button>
          <button className="btn small" onClick={()=>setIntent({type:"configure",task})}>{task.status === "draft" && task.lead_session_id && !task.needs_takeover ? "设置并开始执行" : "设置任务"}</button>
          {canClose && <button className="btn small primary" onClick={()=>setIntent({type:"close",task})}>交付任务</button>}
        </div>}
      </div>
    </DetailSection>
    <DetailSection sectionId="items" label="任务事项" title={<>任务事项（{task.items.length}）</>}
      actions={manage && ["active","draft"].includes(task.status) && <button className="btn small" onClick={()=>setIntent({type:"create",task})}>新建事项</button>}>
      <div className="flow-filters">
        <CustomSelect ariaLabel="筛选事项" value={filter} onChange={setFilter}
          options={[{value:"all",label:"全部事项"},...options(itemStatus),{value:"waiting",label:"等待反馈 " + waiting.length},{value:"replied",label:"待处理回信 "+replies.length}]}/>
        {replies.length>0 && <button className="btn ghost small" onClick={()=>setFilter("replied")}>待处理回信 {replies.length}</button>}
        {waiting.length>0 && <button className="btn ghost small" onClick={()=>setFilter("waiting")}>等待反馈 {waiting.length}</button>}
      </div>
      {!visible.length && <p className="detail-empty">暂无符合条件的事项</p>}
      <DetailList label="任务事项列表">{visible.map(i=>{
        const round = task.dispatches.find(d=>d.item_id===i.id && unresolved(d));
        return <DetailListRow key={i.id} title={i.title} meta={<span className={i.status==="blocked"?"flow-warn":""}>{itemStatus[i.status]}</span>}
          description={[i.blocker,i.progress,i.result_version,i.next_step && "下一步 · "+i.next_step,round && dispatchStatus(round)].filter(Boolean).join(" · ") || i.description}
          onOpen={()=>select(i.id)}/>;
      })}</DetailList>
    </DetailSection>
    {item && <Modal wide title={item.title} onClose={()=>select(undefined)}>
      <div className="flow-fields">
        <b>{itemStatus[item.status]}</b>
        {Object.entries({"受阻原因":item.blocker,"下一步":item.next_step,"进展":item.progress,"成果版本":item.result_version,
          "证据":item.evidence,"验收要求":item.criteria,"验收记录":reviewText(item.review),"工作内容":item.description}).map(([label,value])=>
          value && <div key={label} className="flow-wrap"><b>{label}</b> · {value}</div>)}
        <div className="flow-buttons">
          {executing && item.status!=="review" && <button className="btn" onClick={()=>setIntent({type:"edit",task,item})}>{item.status==="completed" || item.status==="cancelled" ? "重新打开事项" : "更新事项"}</button>}
          {executing && item.status==="review" && <button className="btn primary" onClick={()=>setIntent({type:"review",task,item})}>验收成果</button>}
        </div>
        <b>调度与反馈</b>
        <ul className="flow-log">{task.dispatches.filter(d=>d.item_id===item.id).map(d=><Round key={d.id} d={d} task={task} navigate={navigate} focused={d.id === selected.dispatchId}/>)}</ul>
        {!task.dispatches.some(d=>d.item_id===item.id) && <span>暂无调度记录</span>}
      </div>
    </Modal>}
    {intent && <TaskAction intent={intent} onClose={()=>setIntent(undefined)}/>}
    {history && <History task={task} onClose={()=>setHistory(false)}/>}
  </>;
}
