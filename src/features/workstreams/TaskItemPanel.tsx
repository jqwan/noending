import { useId, useLayoutEffect, useRef, useState } from "react";
import type { Route } from "../../app/routes";
import { DetailContent, DetailFields, DetailListRow, DetailSection } from "../../components/DetailSection";
import Icon, { type IconName } from "../../components/Icon";
import { Field } from "../../components/common";
import { projectLabel, TaskSession } from "./taskPeers";
import MailId from "../../components/MailId";
import { mailKindLabel } from "../sessions/mailboxOrigin";
import { taskDate } from "../../taskDate";
import { peerAddress, dispatchIssue, dispatchStatus, itemStatus, stopVerified } from "../../taskLabels";
import type { Intent } from "./TaskAction";
import { unresolved, type Dispatch, type FlowItem, type Overview } from "./taskSpace";
import "./TaskItemPanel.css";

type Navigate = (route: Route) => void;

function Action({ label, icon, onClick }: { label: string; icon: IconName; onClick: () => void }) {
  return <button type="button" className="btn ghost icon-button small" aria-label={label} title={label} onClick={onClick}>
    <Icon name={icon} />
  </button>;
}

function RecordDetails({ d, reason }: { d: Dispatch; reason?: string }) {
  return <details>
    <summary>指令与投递记录</summary>
    {d.delivery === "delivered" && !stopVerified(d) &&
      <div className="flow-warn">改派前请由负责会话核实原执行已停止。</div>}
    {d.delivery === "failed" && <div className="flow-warn">请由负责会话核实后重新调度。</div>}
    {(d.confirmed_at || d.accepted_at) && <div className="task-round-times small muted">
      {d.confirmed_at && <time dateTime={d.confirmed_at}>确认投递 · {taskDate(d.confirmed_at)}</time>}
      {d.accepted_at && <time dateTime={d.accepted_at}>接单时间 · {taskDate(d.accepted_at)}</time>}
    </div>}
    <DetailFields>
      <Field label="来源会话" copyValue={d.sender_session_id}>{d.sender_session_id}</Field>
      {d.target_session_id && <Field label="目标会话" copyValue={d.target_session_id}>{d.target_session_id}</Field>}
      {d.message_id && <Field label="原信 ID"><MailId id={d.message_id} label="原信 ID" /></Field>}
      {d.instruction && <Field label="工作指令">{d.instruction}</Field>}
      {reason && <Field label="投递说明">{reason}</Field>}
      {d.proof && <Field label="投递依据">{d.proof}</Field>}
      {d.verified_stop && <Field label="核实依据">{d.verified_stop}</Field>}
      <Field label="调度 ID" copyValue={d.id}>{d.id}</Field>
    </DetailFields>
  </details>;
}

function Round({ d, task, navigate, focused, previewId }: {
  d: Dispatch; task: Overview; navigate: Navigate; focused: boolean; previewId?: string;
}) {
  const sessionId = d.target_session_id;
  const target = sessionId && peerAddress(sessionId);
  const issue = dispatchIssue(d);
  const uncertain = d.delivery === "uncertain" && !stopVerified(d);
  const reason = d.approved == null && d.reason !== issue ? d.reason : undefined;
  const project = task.projects.find(p => p.id === d.project_id);
  const projectName = project && projectLabel(project);
  const executor = sessionId ? <span title={sessionId}>
    {projectName?.name || (target ? "远程执行" : "本工作区")} · {target
      ? <TaskSession projects={task.projects} address={sessionId} /> : sessionId.slice(0, 8)}
  </span> : projectName?.label;
  const replies = d.replies?.filter(r => r.message_id !== previewId).reverse();

  return <li tabIndex={focused ? -1 : undefined} data-round={d.id}>
    <DetailListRow icon={<Icon name="send" />} title={`第 ${d.round} 轮`} description={executor}
      meta={<time dateTime={d.created_at}>{taskDate(d.created_at)}</time>}
      actions={sessionId && !target && <Action icon="chat" label={d.approved == null ? "核实原会话" : "查看执行会话"}
        onClick={() => navigate({ view: "session", sessionId })} />} />
    <span className="task-round-status">{dispatchStatus(d)}</span>
    {issue && <strong className="flow-warn">异常 · {issue}</strong>}
    {reason && !issue && !uncertain && <div className="flow-wrap">{reason}</div>}
    {uncertain &&
      <strong className="flow-warn">送达情况不明，请核实原会话，勿重复发送。</strong>}
    {task.reconcile_pending?.filter(r => r.dispatch_id === d.id).map(r =>
      <div className="flow-meta" key={r.message_id}>
        <strong className="flow-warn">回信待核对</strong>
        <MailId id={r.message_id} label="回信 ID" />
        <time dateTime={r.created_at}>{taskDate(r.created_at)}</time>
      </div>)}
    {replies?.map(r => <details key={r.message_id}>
      <summary>
        {r.late ? "迟到回复" : (r.kind && mailKindLabel({ kind: r.kind, feedback: r.feedback })) || "原信回复"} · <time dateTime={r.created_at}>{taskDate(r.created_at)}</time>
      </summary>
      <div className="flow-wrap">{r.body}</div>
      <MailId id={r.message_id} label="回信 ID" />
    </details>)}
    <RecordDetails d={d} reason={issue || uncertain ? reason : undefined} />
  </li>;
}

function ReplyPreview({ body }: { body: string }) {
  const id = useId();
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
    <div id={id} ref={ref} className={expanded ? "flow-wrap" : "flow-wrap task-reply-preview"}>{body}</div>
    {(clamped || expanded) && <button type="button" className="link small" aria-controls={id} aria-expanded={expanded}
      onClick={() => setExpanded(!expanded)}>{expanded ? "收起回信" : "展开完整回信"}</button>}
  </>;
}

export default function TaskItemPanel({ item, rounds, task, navigate, focused, act }: {
  item: FlowItem; rounds: Dispatch[]; task: Overview; navigate: Navigate; focused?: string;
  act?: (intent: Intent) => void;
}) {
  const current = rounds.find(d => d.active);
  const latest = current?.replies?.filter(r => !r.late).pop();
  const pending = task.reconcile_pending?.some(r => rounds.some(d => d.id === r.dispatch_id));
  const editable = !pending && !rounds.some(unresolved) && item.status !== "review" && !item.blocked;
  const reopen = item.status === "completed" || item.status === "cancelled";
  const replyKind = latest?.kind && mailKindLabel({ kind: latest.kind, feedback: latest.feedback });
  const editLabel = reopen ? "重新打开事项" : "更新事项";
  const lead = task.lead_session_id;
  return <div className="task-inspector flow-fields" role="region" aria-label="事项详情">
    <header>
      <h3 className="flow-wrap" tabIndex={-1}>{item.title}</h3>
      <div className="flow-meta">
        <span className="task-state" data-state={itemStatus[item.status]}>{itemStatus[item.status]}</span>
        {item.blocked && <span className="task-state" data-state="受阻">受阻</span>}
        {act && editable && <div className="flow-buttons" role="group" aria-label="事项操作">
          <Action label={editLabel} icon={reopen ? "undo" : "edit"} onClick={() => act({ type: "edit", task, item })} />
          {!reopen && <Action label="完成自办事项" icon="check" onClick={() => act({ type: "review", task, item })} />}
        </div>}
        {item.status === "review" && <>
          <span>由负责会话核对最新回信</span>
          {lead && <Action label="前往负责会话" icon="chat" onClick={() => navigate({ view: "session", sessionId: lead })} />}
        </>}
      </div>
    </header>
    {item.conclusion && <DetailFields>
      <Field label={item.status === "cancelled" ? "取消原因" : "完成结论"}>{item.conclusion}</Field>
    </DetailFields>}
    {current && latest && <DetailSection variant="row" sectionId="item-latest" label="最新回信"
      title={<><Icon name="inbox" />最新回信</>}
      actions={<MailId key={latest.message_id} id={latest.message_id} label="回信 ID" />}>
      <div className="flow-meta">
        <span>来自第 {current.round} 轮{replyKind && " · " + replyKind}</span>
        <time dateTime={latest.created_at}>{taskDate(latest.created_at)}</time>
      </div>
      {latest.body && <ReplyPreview key={latest.message_id} body={latest.body} />}
    </DetailSection>}
    {item.description && <DetailSection variant="row" sectionId="item-requirements" label="工作要求"
      title={<><Icon name="file" />工作要求</>}>
      <DetailContent label="工作要求正文" className="flow-wrap">{item.description}</DetailContent>
    </DetailSection>}
    {!!rounds.length && <section className="task-rounds" aria-label="执行轮次">
      <h4>执行轮次（{rounds.length}）</h4>
      <ol className="flow-log">{rounds.map(d => <Round key={d.id} d={d} task={task} navigate={navigate}
        previewId={latest?.message_id} focused={d.id === focused} />)}</ol>
    </section>}
  </div>;
}
