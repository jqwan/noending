import { useLayoutEffect, useRef, useState } from "react";
import type { Route } from "../../app/routes";
import { Field } from "../../components/common";
import { projectLabel, TaskSession } from "./taskPeers";
import MailId from "../../components/MailId";
import { taskDate } from "../../taskDate";
import { peerAddress, dispatchIssue, dispatchStatus, itemStatus, reviewText, stopVerified } from "../../taskLabels";
import type { Intent } from "./TaskAction";
import { unresolved, type Dispatch, type FlowItem, type Overview } from "./taskSpace";
import "./TaskItemPanel.css";

type Navigate = (route: Route) => void;

function Round({d,task,navigate,focused}: {d:Dispatch; task:Overview; navigate:Navigate; focused:boolean}) {
  const check = d.delivery==="uncertain" && !stopVerified(d);
  const sessionId = d.target_session_id;
  const target = sessionId && peerAddress(sessionId);
  const issue = dispatchIssue(d);
  const project = task.projects.find(p => p.id===d.project_id);
  const projectName = project ? projectLabel(project) : undefined;
  return <li tabIndex={focused ? -1 : undefined} data-round={d.id}>
    <div className="flow-meta">
      <b>第 {d.round} 轮</b>
      {!unresolved(d) && <span className="muted">历史轮次</span>}
      <time dateTime={d.created_at}>{taskDate(d.created_at)}</time>
    </div>
    <span className="task-round-status">{dispatchStatus(d)}</span>
    {sessionId ? <div className="flow-wrap small muted" title={sessionId}>
      {projectName?.name || (target ? "远程执行" : d.project_id || "本工作区")} · {target
        ? <TaskSession projects={task.projects} address={sessionId} /> : sessionId.slice(0,8)}
    </div> : projectName && <div className="flow-wrap small muted">{projectName.label}</div>}
    {issue && <strong className="flow-wrap flow-warn">异常 · {issue}</strong>}
    {d.confirmed_at && <time className="small muted" dateTime={d.confirmed_at}>确认投递 · {taskDate(d.confirmed_at)}</time>}
    {d.verified_stop && <div className="flow-wrap">核实依据 · {d.verified_stop}</div>}
    {d.reason && d.reason !== issue && <div className="flow-wrap">{d.reason}</div>}
    {check ? <strong className="flow-warn">送达情况不明，请核实原会话，勿重复发送。</strong>
      : !d.active ? null : d.delivery==="failed" || d.delivery==="revoked" ? <span>请由负责会话核实后重新调度</span>
      : sessionId && !issue && d.feedback==="none" && !stopVerified(d) && <span>继续等待，尚未收到反馈</span>}
    {d.delivery === "delivered" && !stopVerified(d) &&
      <span className="flow-warn">改派前须由负责会话核实原执行已停止，收到回信也需核实。</span>}
    {sessionId && !target && <button className="btn small" onClick={() => navigate({view:"session",sessionId})}>核实原会话</button>}
    <details><summary>指令与投递记录</summary>
      <div className="flow-wrap">来源 · {d.sender_session_id}</div>
      {sessionId && <div className="flow-wrap">目标 · {sessionId}</div>}
      {d.accepted_at && <time dateTime={d.accepted_at}>接单时间 · {taskDate(d.accepted_at)}</time>}
      {d.message_id && <MailId id={d.message_id} label="原信 ID"/>}
      <div className="flow-wrap">{[d.instruction,d.proof,d.id].filter(Boolean).join("\n")}</div>
    </details>
    {task.reconcile_pending?.filter(r => r.dispatch_id === d.id).map(r =>
      <div className="flow-meta" key={r.message_id}>
        <strong className="flow-warn">回信待核对</strong><time>{taskDate(r.created_at)}</time>
        <MailId id={r.message_id} label="回信 ID" />
      </div>)}
    {d.replies?.map(r => <details key={r.message_id}>
      <summary>{r.late ? "迟到回复" : "原信回复"} · <time dateTime={r.created_at}>{taskDate(r.created_at)}</time> · {r.body?.slice(0,64)}</summary>
      <div className="flow-wrap">{r.body}</div><MailId id={r.message_id} label="回信 ID"/>
    </details>)}
  </li>;
}

function ReplyPreview({ body }: { body: string }) {
  const ref = useRef<HTMLDivElement>(null);
  const [clamped, setClamped] = useState(false);
  const [expanded, setExpanded] = useState(false);
  useLayoutEffect(() => {
    const el = ref.current;
    if (!el || expanded) return;
    const measure = () => setClamped(el.scrollHeight > el.clientHeight + 1);
    measure();
    if (typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(measure);
    observer.observe(el);
    return () => observer.disconnect();
  }, [body, expanded]);

  return <>
    <div ref={ref} className={expanded ? "flow-wrap" : "flow-wrap task-reply-preview"}>{body}</div>
    {(clamped || expanded) && <button type="button" className="link small" aria-expanded={expanded}
      onClick={() => setExpanded(!expanded)}>{expanded ? "收起回信" : "展开完整回信"}</button>}
  </>;
}

export default function TaskItemPanel({ item, rounds, task, navigate, focused, act }: {
  item: FlowItem; rounds: Dispatch[]; task: Overview; navigate: Navigate; focused?: string;
  act?: (intent: Intent) => void;
}) {
  const current = rounds[0];
  const replies = current?.replies?.filter(r => !r.late) ?? [];
  const latest = replies[replies.length - 1];
  const review = item.status === "review";
  const assignedReview = review && current?.active && current.feedback === "replied";
  const reopen = item.status === "completed" || item.status === "cancelled";
  const fields = [
    ["工作内容", item.description], ["受阻原因", item.blocker], ["下一步", item.next_step], ["当前进展", item.progress],
    [current?.active ? "上次成果版本" : "成果版本", item.result_version], [current?.active ? "上次证据" : "证据", item.evidence],
    ["验收记录", reviewText(item.review)],
  ].filter(([, value]) => value);
  return <div className="task-inspector flow-fields" role="region" aria-label="事项详情">
    <header>
      <h3 className="flow-wrap" tabIndex={-1}>{item.title}</h3>
      <div className="flow-meta">
        <span className="task-state" data-state={itemStatus[item.status]}>{itemStatus[item.status]}</span>
        {current && <span>最近调度 · 第 {current.round} 轮</span>}
      </div>
    </header>
    {latest && <div className="task-latest">
      <div className="flow-meta"><b>最新回信</b><time dateTime={latest.created_at}>{taskDate(latest.created_at)}</time></div>
      {latest.body && <ReplyPreview key={latest.message_id} body={latest.body} />}
    </div>}
    {!!fields.length && <dl className="detail-fields">
      {fields.map(([label, value]) => <Field key={label} label={label}>{value}</Field>)}
    </dl>}
    {assignedReview && <div className="small muted">由负责会话核对最新回信并验收或打回。</div>}
    {act && !assignedReview && <button className={review ? "btn primary" : "btn"} onClick={() =>
      act({ type: review ? "review" : "edit", task, item })}>
      {review ? "验收成果" : reopen ? "重新打开事项" : "更新事项"}
    </button>}
    <div className="task-rounds">
      <h4>调度与反馈（{rounds.length}）</h4>
      <ul className="flow-log">{rounds.map(d => <Round key={d.id} d={d} task={task} navigate={navigate}
        focused={d.id === focused} />)}</ul>
      {!rounds.length && <div className="detail-empty">暂无调度记录</div>}
    </div>
  </div>;
}
