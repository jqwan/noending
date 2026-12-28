import { ScheduleEditor } from "../schedules/SessionSchedules";
import { sessionSchedules } from "../schedules/resources";
import type { ScheduleDefinition, SessionSchedule } from "../../types";
import { ItemFilter, TaskOverview } from "./TaskOverview";
import DevelopmentRows from "./DevelopmentRows";
import TaskItemPanel from "./TaskItemPanel";
import { useLayoutEffect, useRef, useState, type ReactNode } from "react";
import type { Route } from "../../app/routes";
import { DetailLayout, useDetailPanel } from "../../components/DetailLayout";
import { useViewState } from "../../hooks/useViewState";
import { Modal } from "../../components/common";
import { DetailSection, DetailList, DetailListRow } from "../../components/DetailSection";
import { ReadFailure } from "../../components/ActionDialog";
import Icon from "../../components/Icon";
import { taskDate } from "../../taskDate";
import { dispatchIssue, dispatchStatus, itemCompletion, itemRows, filterItems, requiresCheck } from "../../taskLabels";
import { taskOverview, useTaskWrite, unresolved, useSpaceQuery, type Overview, type Activity } from "./taskSpace";
import TaskAction, {type Intent} from "./TaskAction";

type Navigate = (r: Route) => void;

const verbs: Record<string,string> = {
  task_create:"创建任务", task_start:"开始或恢复任务", task_pause:"暂停任务", task_cancel:"取消任务",
  task_close:"交付任务", task_transfer:"变更负责会话", task_archive:"归档任务", task_restore:"取消归档",
};

function ActivityRow({ event, open }: { event: Activity; open: (id: string) => void }) {
  const session = (id: string) => <button className="link" title={id} onClick={() => open(id)}>
    会话 · {id.slice(0, 8)}
  </button>;
  return <li>
    <div className="flow-meta">
      <b>{verbs[event.kind] ?? event.kind}</b>
      <time dateTime={event.created_at}>{taskDate(event.created_at)}</time>
    </div>
    <div className="task-activity-actor small muted">
      {event.actor ? session(event.actor) : "用户"}
      {event.kind === "task_transfer" && event.lead_session_id && <>
        <Icon name="arrowRight" />{session(event.lead_session_id)}
      </>}
    </div>
  </li>;
}

function History({ task, onClose, navigate }: { task: Overview; onClose: () => void; navigate: Navigate }) {
  const [before,setBefore] = useState<number[]>([]);
  const page = useSpaceQuery<Overview>(task.id,{kind:"task_get",before:before[before.length-1]},undefined,before.length>0);
  const data = before.length ? page.value : task;
  const open = (sessionId: string) => {
    onClose();
    navigate({ view: "session", sessionId });
  };
  return <Modal title="活动记录" onClose={onClose}>
    {page.error && <ReadFailure message={page.error} retry={page.retry}/>}
    {data && !data.activities.length && <p className="detail-empty">暂无活动记录</p>}
    <ul className="flow-log">{data?.activities.map(event =>
      <ActivityRow key={event.id} event={event} open={open} />)}</ul>
    {(before.length > 0 || !!data?.next_cursor) && <div className="flow-buttons">
      <button className="btn" disabled={!before.length} onClick={()=>setBefore(before.slice(0,-1))}>上一页</button>
      <button className="btn" disabled={!data?.next_cursor} onClick={()=>setBefore([...before,data!.next_cursor!])}>下一页</button>
    </div>}
  </Modal>;
}

type FocusTarget = { itemId?: string; dispatchId?: string };
type Props = {
  task: Overview; navigate: Navigate; initialItem?: string; initialDispatch?: string;
  info?: ReactNode; children?: ReactNode;
};

export default function TaskFlow({task,navigate,initialItem,initialDispatch,info,children}: Props) {
  const panel = useDetailPanel()!;
  const [selected, setSelected] = useViewState<FocusTarget>("task.selection." + task.id, {});
  const [tab, setTab] = useViewState<"item" | "info">("task.tab." + task.id, "item");
  const [filter,setFilter] = useViewState("task.items.filter." + task.id, "all");
  const [intent,setIntent] = useState<Intent>();
  const [history,setHistory] = useState(false);
  const [follow, setFollow] = useState<{ lead: string; draft?: ScheduleDefinition; schedule?: SessionSchedule }>();
  const [reopening, setReopening] = useState(false);
  const [actionError, setActionError] = useState("");
  const write = useTaskWrite(task.id);
  const lead = task.lead_session_id;
  async function editFollowUp(id: string) {
    if (!lead) return;
    setActionError("");
    try {
      const schedule = (await sessionSchedules.refresh(lead)).find(s => s.id === id && s.definition.task_id === task.id);
      if (schedule) setFollow({lead, schedule});
      else void taskOverview.refresh(task.id).catch(() => {});
    } catch (e) { setActionError(String(e)); }
  }
  async function reopen() {
    setReopening(true);
    setActionError("");
    try { await write({kind:"task_update", version:task.version, status:"active"}); }
    catch (e) { setActionError(String(e)); }
    finally { setReopening(false); }
  }
  const focus = useRef<FocusTarget>();
  const pendingItem = useRef<string>();
  const rows = itemRows(task.items, task.dispatches);
  const {shown, filters} = filterItems(rows, filter, true);
  const current = shown.find(row => row.item.id === selected.itemId) ?? shown[0];
  useLayoutEffect(() => {
    if (current && current.item.id !== selected.itemId && !focus.current) {
      setSelected({itemId: current.item.id});
    }
  }, [current?.item.id, selected.itemId]);
  const showing = !!current && tab === "item";
  const manage = task.can_manage && task.visibility === "normal";
  const canFollow = manage && !task.needs_takeover && (task.status === "active" || task.status === "completed");
  const canAdd = manage && ["active", "draft"].includes(task.status);
  const executing = manage && task.status === "active" && !task.needs_takeover;
  const canClose = executing && task.items.some(i=>i.status==="completed") &&
    task.items.every(i=>i.status==="completed" || i.status==="cancelled") && !task.dispatches.some(unresolved);
  const checks = task.dispatches.filter(requiresCheck);
  const select = (itemId: string, dispatchId?: string) => {
    pendingItem.current = undefined;
    // An explicit link to an old round takes precedence over a remembered filter.
    if (!shown.some(row => row.item.id === itemId)) {
      setFilter(rows.find(row => row.item.id === itemId)?.item.status === "cancelled" ? "cancelled" : "all");
    }
    const target = {itemId, dispatchId};
    focus.current = target;
    setSelected(target);
    setTab("item");
  };
  // Filters and live updates can also replace the displayed item. Reset only
  // the item pane and leave keyboard focus on the triggering control.
  useLayoutEffect(() => {
    const scroller = panel.element.current?.querySelector(".task-inspector")?.closest(".detail-panel-scroll");
    if (scroller) scroller.scrollTop = 0;
  }, [current?.item.id, panel.element]);

  // 旧快照可能还没有目标事项。每次导航只等待一次，手动选择也会结束等待。
  useLayoutEffect(() => {
    pendingItem.current = initialItem;
  }, [initialItem, initialDispatch, task.id]);
  useLayoutEffect(() => {
    const id = pendingItem.current;
    if (id && task.items.some(item => item.id === id)) select(id, initialDispatch);
  });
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
    const reveal = () => {
      (round ?? head)?.focus({preventScroll: true});
      round?.querySelector(".detail-list-open")?.scrollIntoView?.({block: "nearest"});
    };
    if (round?.closest("[hidden]")) {
      // The round expands its parent section in the same layout pass.
      requestAnimationFrame(reveal);
    } else {
      reveal();
    }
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
    {canFollow && follow && lead && lead === follow.lead && (follow.draft ?? follow.schedule?.definition)?.task_id === task.id &&
      <ScheduleEditor key={lead} sessionId={lead} task={follow.schedule} draft={follow.draft}
      onClose={() => setFollow(undefined)} onSaved={() => {
        void sessionSchedules.refresh(lead).catch(() => {});
        void taskOverview.refresh(task.id).catch(() => {});
      }} />}
    <DetailLayout panel={info} alternate={{tools, visible:showing, content:current &&
      <TaskItemPanel key={current.item.id} item={current.item} rounds={current.history} task={task}
        navigate={navigate} focused={selected} act={executing ? setIntent : undefined} />}}>
      {children}
      <TaskOverview task={task} items={task.items} openLead={sessionId => navigate({ view: "session", sessionId })}
        onHistory={() => setHistory(true)}>
        <DevelopmentRows task={task} navigate={navigate} />
        {checks.map(d => <button className="btn small task-check" key={d.id} onClick={()=>select(d.item_id,d.id)}>
          {d.delivery === "uncertain" ? "送达待核实" : "须核实原执行已停止"} · {task.items.find(i=>i.id===d.item_id)?.title} · 第 {d.round} 轮
        </button>)}
        {manage && task.status !== "cancelled" && (task.needs_takeover || !task.lead_session_id) &&
          <button className="btn small task-next" onClick={() => setIntent({type:"transfer", task})}>
            <Icon name="chat" />{task.lead_session_id ? "交接任务" : "指定负责会话"}
          </button>}
        {manage && task.status === "draft" && task.lead_session_id && !task.needs_takeover &&
          <button className="btn primary small task-next" onClick={() => setIntent({type:"configure",task})}>设置并开始执行</button>}
        {(canClose || (canFollow && lead)) && <div className="flow-buttons">
          {task.status === "completed" &&
            <button type="button" className="btn small" disabled={reopening} onClick={() => void reopen()}>重新打开任务</button>}
          {canClose && <button className="btn small primary" onClick={() => setIntent({type:"close",task})}>交付任务</button>}
          {lead && <button type="button" className="btn ghost small task-next" onClick={() => setFollow({ lead, draft: {
            task_id: task.id, name: "跟进 · " + task.title, description: "",
            frequency: {kind:"once", at:Math.floor(Date.now()/60000)*60+1800},
          }})}><Icon name="clock" />安排跟进</button>}
        </div>}
        {actionError && <span role="alert" className="small warning">{actionError}</span>}
      </TaskOverview>
      {lead && !!task.follow_ups?.length && <DetailSection sectionId="follow-ups" label="后续跟进"
        title={<><Icon name="clock" />后续跟进（{task.follow_ups.length}）</>}>
        <DetailList label="跟进计划">{task.follow_ups.map(plan => <DetailListRow key={plan.id}
          title={plan.name} description={"下次 " + taskDate(new Date(plan.next_at * 1000).toISOString())}
          onOpen={canFollow ? () => void editFollowUp(plan.id) : undefined} />)}</DetailList>
      </DetailSection>}
      <DetailSection sectionId="items" label="任务事项" title={<><Icon name="tasksExpanded" />事项（{shown.length}）</>}
        actions={({expanded}) => <>
          {expanded && rows.length > 0 && <ItemFilter filters={filters} value={filter} onChange={setFilter} />}
          {canAdd && <button type="button" className="btn ghost icon-button small"
            title="新建事项" aria-label="新建事项" onClick={() => setIntent({type:"create",task})}><Icon name="plus" /></button>}
        </>}>
        {!shown.length && <div className="detail-empty">
          {rows.length ? "没有符合条件的事项" : "暂无事项"}
          {rows.length > 0 && filter !== "all" && <button className="link" onClick={() => setFilter("all")}>清除筛选</button>}
        </div>}
        {shown.length > 0 && <DetailList label="任务事项列表">{shown.map(({item:i, states, active, check}) => {
          const issue = i.issue || (active && dispatchIssue(active, i));
          const hint = check ? "请先核实原会话" :
            issue || (active?.feedback === "none" && !active.accepted_at && dispatchStatus(active))
            || itemCompletion(i);
          return <DetailListRow key={i.id} title={i.title} description={hint}
            icon={<span className="task-item-mark" data-status={i.status}>
              {i.status === "completed" && <Icon name="check" />}
              {i.status === "cancelled" && <Icon name="minus" />}
              {i.status === "review" && <Icon name="clock" />}
            </span>}
            selected={panel.open && showing && current.item.id===i.id}
            meta={<span className="flow-meta">{states.map(state =>
              <span key={state} className="task-state" data-state={state}>{state}</span>)}</span>}
            onOpen={() => select(i.id, check?.id)} />;
        })}</DetailList>}
      </DetailSection>
    </DetailLayout>
    {intent && <TaskAction intent={intent} onClose={()=>setIntent(undefined)}/>}
    {history && <History task={task} navigate={navigate} onClose={()=>setHistory(false)}/>}
  </>;
}
