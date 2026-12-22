import { TaskSession } from "./taskPeers";
import TaskProgress from "./TaskProgress";
import ReconcileQueue from "./ReconcileQueue";
import TaskItemPanel from "./TaskItemPanel";
import { useLayoutEffect, useRef, useState, type ReactNode } from "react";
import type { Route } from "../../app/routes";
import { DetailLayout, useDetailPanel } from "../../components/DetailLayout";
import { useViewState } from "../../hooks/useViewState";
import { Modal } from "../../components/common";
import { DetailSection, DetailList, DetailListRow } from "../../components/DetailSection";
import { ReadFailure } from "../../components/ActionDialog";
import CustomSelect from "../../components/CustomSelect";
import Icon from "../../components/Icon";
import { taskDate } from "../../taskDate";
import { peerAddress, deliveries, feedback, dispatchStatus, itemRows, requiresCheck, itemStatus } from "../../taskLabels";
import { unresolved, options, useSpaceQuery, type Overview, type Activity } from "./taskSpace";
import TaskAction, {type Intent} from "./TaskAction";
import { TaskStats } from "./WorkstreamCard";

type Navigate = (r: Route) => void;
const verbs:Record<string,string> = {task_reviewed:"确认已查阅",task_create:"创建任务",task_update:"更新任务",task_close:"交付任务",task_transfer:"变更负责会话",
  item_create:"创建事项",item_update:"更新事项",item_review:"验收事项",document_save:"保存文档",document_restore:"恢复文档",
  dispatch_create:"创建调度",dispatch_cancel:"结束调度",mailbox_reply:"原信回复",
  dispatch_accepted:"执行会话接单",dispatch_progress:"同步派工进展",
  dispatch_delivery:"记录投递状态",dispatch_feedback:"关联调度回信"};

function ActivityRow({ event, task }: { event: Activity; task: Overview }) {
  const { actor, kind, data } = event;
  const systemEvent = kind.startsWith("dispatch_") && kind !== "dispatch_create" && kind !== "dispatch_cancel";
  const source = !actor ? (systemEvent ? "系统" : "用户") : peerAddress(actor)
    ? <TaskSession projects={task.projects} address={actor} /> : "会话 · " + actor;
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


type FocusTarget = { itemId?: string; dispatchId?: string };
type Props = {
  task: Overview; navigate: Navigate; initialItem?: string; initialDispatch?: string;
  info?: ReactNode; documents?: ReactNode; summary?: ReactNode; children?: ReactNode;
};

export default function TaskFlow({task,navigate,initialItem,initialDispatch,info,documents,summary,children}: Props) {
  const panel = useDetailPanel()!;
  const [selected, setSelected] = useViewState<FocusTarget>("task.selection." + task.id, {});
  const [tab, setTab] = useViewState<"item" | "info">("task.tab." + task.id, "item");
  const [filter,setFilter] = useViewState("task.filter." + task.id, "all");
  const [onlyAttention, setOnlyAttention] = useViewState("task.attention." + task.id, false);
  const [intent,setIntent] = useState<Intent>();
  const [history,setHistory] = useState(false);
  const focus = useRef<FocusTarget>();
  const lastPage = useRef(Boolean(documents));
  useLayoutEffect(() => {
    if (lastPage.current !== Boolean(documents) && panel.drawer && panel.open) panel.close();
    lastPage.current = Boolean(documents);
  }, [panel, documents]);
  const rows = itemRows(task.items, task.dispatches, task.reconcile_pending);
  const current = rows.find(row => row.item.id === selected.itemId) ?? rows[0];
  useLayoutEffect(() => {
    if (current && current.item.id !== selected.itemId && !focus.current) {
      setSelected({itemId: current.item.id});
    }
  }, [current?.item.id, selected.itemId]);
  const showing = !!current && tab === "item";
  const manage = task.can_manage && task.visibility === "normal";
  const executing = manage && task.status === "active" && !task.needs_takeover;
  const canClose = executing && !task.reconcile_pending?.length && task.items.some(i=>i.status==="completed") &&
    task.items.every(i=>i.status==="completed" || i.status==="cancelled") && !task.dispatches.some(unresolved);
  const checks = task.dispatches.filter(requiresCheck);
  const filtered = rows.filter(({item, active, replied}) => filter === "all" || filter === item.status ||
    (filter === "replied" && replied) ||
    (filter === "waiting" && active?.feedback === "none" && !requiresCheck(active)));
  const attention = filtered.filter(row => row.flags.length);
  const visible = onlyAttention ? attention : filtered;
  const select = (itemId: string, dispatchId?: string) => {
    // An explicit link to an old round takes precedence over a remembered filter.
    if (!visible.some(row => row.item.id === itemId)) {
      setOnlyAttention(false);
      setFilter("all");
    }
    const target = {itemId, dispatchId};
    focus.current = target;
    setSelected(target);
    setTab("item");
  };
  // A route may point at a historical round. Only follow it on navigation, never on a polling refresh.
  useLayoutEffect(() => {
    if (initialItem && task.items.some(i => i.id === initialItem)) select(initialItem, initialDispatch);
  }, [initialItem, initialDispatch, task.id]);
  useLayoutEffect(() => {
    if (focus.current !== selected || !showing) return;
    if (!panel.open) {
      panel.show();
      return;
    }
    if (!panel.element.current) return;
    const root = panel.element.current;
    const head = root.querySelector<HTMLElement>(".task-inspector h3");
    const scroller = head?.closest(".detail-panel-scroll");
    if (!scroller) return;
    focus.current = undefined;
    scroller.scrollTop = 0;
    const round = Array.from(root.querySelectorAll<HTMLElement>("[data-round]"))
      .find(el => el.dataset.round === selected.dispatchId);
    (round ?? head)?.focus({preventScroll: true});
    round?.scrollIntoView?.({block: "nearest"});
  }, [panel, selected, showing]);

  const tools = <>
    {panel.drawer && <button className="btn ghost icon-button" aria-label="返回主区" onClick={panel.close}>
      <Icon name="arrowLeft" />
    </button>}
    <div className="settings-seg" role="group" aria-label="右栏内容">
      <button type="button" disabled={!current} className={showing ? "on" : ""} aria-pressed={showing}
        onClick={() => setTab("item")}>事项</button>
      <button type="button" className={!showing ? "on" : ""} aria-pressed={!showing}
        onClick={() => setTab("info")}>资料</button>
    </div>
  </>;
  return <>
    <DetailLayout panel={<>
      {info}
      <button type="button" className="btn small" onClick={() => setHistory(true)}>查看活动记录</button>
    </>} alternate={{tools, visible:showing, content:current &&
      <TaskItemPanel key={current.item.id} item={current.item} rounds={current.history} task={task}
        navigate={navigate} focused={selected.dispatchId} act={executing ? setIntent : undefined} />}}>
      {children}
      {documents ?? <>
        <DetailSection sectionId="flow" label="当前进展" title={<><Icon name="pulse"/>当前进展</>}
          actions={<button className="btn ghost small" onClick={()=>setHistory(true)}>活动记录</button>}>
          <div className="flow-fields task-overview">
            <div className="flow-meta"><TaskStats card={task} />
              {task.lead_session_id && <button type="button" className="link" title={task.lead_session_id}
                onClick={() => navigate({view:"session",sessionId:task.lead_session_id!})}>负责会话 <Icon name="chevronRight"/></button>}
            </div>
            <TaskProgress counts={task.counts} items={task.items} />
            {task.conclusion ? <div className="flow-result flow-wrap">交付结论 · {task.conclusion}</div> :
              (task.progress || task.next_step) && <dl className="task-updates">
                {task.progress && <><dt>最近进展</dt><dd className="flow-wrap">{task.progress}</dd></>}
                {task.next_step && <><dt>下一步</dt><dd className="flow-wrap">{task.next_step}</dd></>}
              </dl>}
            {task.transfer_agent_id && <span className="flow-wrap">待接收移交 · {task.transfer_agent_id}</span>}
            <ReconcileQueue task={task} open={d => select(d.item_id, d.id)} />
            {checks.map(d => <button className="btn small task-check" key={d.id} onClick={()=>select(d.item_id,d.id)}>
              {d.delivery === "uncertain" ? "送达待核实" : "须核实原执行已停止"} · {task.items.find(i=>i.id===d.item_id)?.title} · 第 {d.round} 轮
            </button>)}
            {manage && !["completed","cancelled"].includes(task.status) && (task.needs_takeover || !task.lead_session_id) &&
              <button className="btn small" onClick={()=>setIntent({type:"transfer",task})}>{task.lead_session_id ? "变更负责会话" : "指定负责人"}</button>}
            {manage && task.status==="draft" && task.lead_session_id && !task.needs_takeover &&
              <button className="btn primary small" onClick={()=>setIntent({type:"configure",task})}>设置并开始执行</button>}
            {canClose && <button className="btn small primary" onClick={()=>setIntent({type:"close",task})}>交付任务</button>}
          </div>
        </DetailSection>
        <DetailSection sectionId="items" label="任务事项" title={<><Icon name="tasksExpanded" />事项（{task.items.length}）</>}
          actions={manage && ["active","draft"].includes(task.status) && <button className="btn small" onClick={()=>setIntent({type:"create",task})}>
            <Icon name="plus" />新建事项</button>}>
          <div className="flow-filters">
            <div className="settings-seg" role="group" aria-label="事项范围">
              <button aria-pressed={!onlyAttention} className={!onlyAttention ? "on" : ""}
                onClick={() => setOnlyAttention(false)}>全部</button>
              <button aria-pressed={onlyAttention} className={onlyAttention ? "on" : ""}
                onClick={() => setOnlyAttention(true)}>需关注 {attention.length}</button>
            </div>
            <CustomSelect ariaLabel="筛选事项" value={filter} onChange={setFilter}
              options={[{value:"all",label:"全部状态"},...options(itemStatus),
                {value:"waiting",label:"等待反馈"},{value:"replied",label:"待处理回信"}]}/>
          </div>
          {!visible.length && <p className="detail-empty">{!rows.length ? "暂无事项" : "没有符合条件的事项"}</p>}
          <DetailList label="任务事项列表">{visible.map(({item:i, flags, active, check, unlinked}) => {
            const state = flags[0] ?? itemStatus[i.status];
            const hint = check ? "请先核实原会话" : unlinked ? "回信尚未关联到原轮次" :
              i.blocker || i.next_step || i.progress || (active && dispatchStatus(active)) || i.result_version || i.description;
            return <DetailListRow key={i.id} title={i.title} description={hint}
              icon={<span className="task-item-mark" data-status={i.status}>
                {i.status === "completed" && <Icon name="check" />}
                {i.status === "cancelled" && <Icon name="minus" />}
                {i.status === "blocked" && <Icon name="pause" />}
                {i.status === "review" && <Icon name="clock" />}
              </span>}
              selected={panel.open && showing && current.item.id===i.id}
              meta={<span className="task-state" data-state={state}>{state}</span>}
              onOpen={() => select(i.id, (check ?? unlinked)?.id)} />;
          })}</DetailList>
        </DetailSection>
        {summary}
      </>}
    </DetailLayout>
    {intent && <TaskAction intent={intent} onClose={()=>setIntent(undefined)}/>}
    {history && <History task={task} onClose={()=>setHistory(false)}/>}
  </>;
}
