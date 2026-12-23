import type { Route } from "../../app/routes";
import { DetailContent, DetailSection } from "../../components/DetailSection";
import Icon, { type IconName } from "../../components/Icon";
import { projectLabel, TaskSession } from "./taskPeers";
import MailId from "../../components/MailId";
import { feedbackLabel } from "../sessions/mailboxOrigin";
import { taskDate } from "../../taskDate";
import { peerAddress, itemOutcome, itemStatus } from "../../taskLabels";
import type { Intent } from "./TaskAction";
import { unresolved, type Dispatch, type FlowItem, type Overview } from "./taskSpace";
import { RoundDetails, TextPreview } from "./RoundDetails";
import { RoundEntry } from "./ExecutionRounds";
import "./TaskItemPanel.css";

type Navigate = (route: Route) => void;

function Action({ label, icon, onClick }: { label: string; icon: IconName; onClick: () => void }) {
  return <button type="button" className="btn ghost icon-button small" aria-label={label} title={label} onClick={onClick}>
    <Icon name={icon} />
  </button>;
}

function Round({ d, item, task, navigate, focused, previewId }: {
  d: Dispatch; item: FlowItem; task: Overview; navigate: Navigate; focused?: { dispatchId?: string }; previewId?: string;
}) {
  const sessionId = d.target_session_id;
  const target = sessionId && peerAddress(sessionId);
  const project = task.projects.find(p => p.id === d.project_id);
  const projectName = project && projectLabel(project);
  const executor = sessionId ? <span className="round-executor" title={sessionId}>
    <span className="round-project" title={projectName?.label}>{projectName?.name || (target ? "远程执行" : "本工作区")}</span>
    <span> · {target ? <TaskSession projects={task.projects} address={sessionId} /> : sessionId.slice(0, 8)}</span>
  </span> : projectName && <span className="round-project" title={projectName.label}>{projectName.label}</span>;

  return <RoundEntry round={d} item={item} reveal={focused} executor={executor}
    action={sessionId && !target && <Action icon="chat" label={d.approved == null ? "核实原会话" : "查看执行会话"}
      onClick={() => navigate({ view: "session", sessionId })} />}>
    <RoundDetails d={d} item={item} task={task} previewId={previewId} />
  </RoundEntry>;
}

export default function TaskItemPanel({ item, rounds, task, navigate, focused, act }: {
  item: FlowItem; rounds: Dispatch[]; task: Overview; navigate: Navigate; focused?: { dispatchId?: string };
  act?: (intent: Intent) => void;
}) {
  // History is newest first. Never reuse an older verdict after reopening or self-completion.
  const outcome = itemOutcome(item, rounds[0]);
  const accepted = item.status === "completed" && !item.conclusion && rounds[0]?.approved;
  const source = accepted ? rounds[0] : outcome ? undefined : rounds.find(d => d.active);
  const latest = source?.replies?.filter(r => !r.late).pop();
  const label = outcome?.label ?? "最新回信";
  const result = latest?.body || outcome?.text;
  const icon = item.status === "cancelled" ? "minus" : outcome ? "check" : "inbox";
  const editable = !rounds.some(unresolved) && item.status !== "review" && !item.blocked;
  const reopen = item.status === "completed" || item.status === "cancelled";
  const replyKind = feedbackLabel(latest?.feedback);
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
    {(outcome || latest) && <DetailSection variant="row" sectionId={outcome ? "item-outcome" : "item-latest"} label={label}
      title={<><Icon name={icon} />{label}</>}
      actions={latest && <MailId key={latest.message_id} id={latest.message_id} label="回信 ID" />}>
      {source && latest && <div className="flow-meta">
        <span>来自第 {source.round} 轮{accepted ? " · 验收通过" : replyKind && " · " + replyKind}</span>
        <time dateTime={latest.created_at}>{taskDate(latest.created_at)}</time>
      </div>}
      {result && <TextPreview key={latest?.message_id ?? item.revision} body={result} label={latest ? "回信" : label} />}
    </DetailSection>}
    {item.description && <DetailSection variant="row" sectionId="item-requirements" label="工作要求"
      title={<><Icon name="file" />工作要求</>}>
      <DetailContent label="工作要求正文" className="flow-wrap">{item.description}</DetailContent>
    </DetailSection>}
    {!!rounds.length && <DetailSection variant="row" sectionId="item-rounds" label="执行轮次"
      title={<><Icon name="clock" />执行轮次（{rounds.length}）</>}>
      <ol className="execution-rounds">{rounds.map(d => <Round key={d.id} d={d} item={item} task={task} navigate={navigate}
        previewId={latest?.message_id} focused={d.id === focused?.dispatchId ? focused : undefined} />)}</ol>
    </DetailSection>}
  </div>;
}
