import { useState } from "react";
import type { Route } from "../../app/routes";
import { DetailSection } from "../../components/DetailSection";
import Icon, { type IconName } from "../../components/Icon";
import { projectLabel, TaskSession } from "./taskPeers";
import Notice from "../../components/Notice";
import { peerAddress, itemCompletion, itemStatus } from "../../taskLabels";
import type { Intent } from "./TaskAction";
import { unresolved, useTaskWrite, type Dispatch, type FlowItem, type Overview } from "./taskSpace";
import { RoundDetails, TextPreview, Timestamp } from "./RoundDetails";
import { RoundEntry } from "./ExecutionRounds";
import "./TaskItemPanel.css";

type Navigate = (route: Route) => void;

function Action({ label, icon, disabled, onClick }: { label: string; icon: IconName; disabled?: boolean; onClick: () => void }) {
  return <button type="button" className="btn ghost icon-button small" aria-label={label} title={label} disabled={disabled} onClick={onClick}>
    <Icon name={icon} />
  </button>;
}

function Round({ d, item, task, navigate, focused, defaultOpen }: {
  d: Dispatch; item: FlowItem; task: Overview; navigate: Navigate; focused?: { dispatchId?: string }; defaultOpen: boolean;
}) {
  const sessionId = d.target_session_id;
  const target = sessionId && peerAddress(sessionId);
  const project = task.projects.find(p => p.id === d.project_id);
  const projectName = project && projectLabel(project);
  const executor = sessionId ? <span className="round-executor" title={sessionId}>
    <span className="round-project" title={projectName?.label}>{projectName?.name || (target ? "远程执行" : "本工作区")}</span>
    <span> · {target ? <TaskSession projects={task.projects} address={sessionId} /> : sessionId.slice(0, 8)}</span>
  </span> : projectName && <span className="round-project" title={projectName.label}>{projectName.label}</span>;

  return <RoundEntry round={d} item={item} defaultOpen={defaultOpen} reveal={focused} executor={executor}
    action={sessionId && !target && <Action icon="chat" label={d.approved == null ? "核实原会话" : "查看执行会话"}
      onClick={() => navigate({ view: "session", sessionId })} />}>
    <RoundDetails d={d} />
  </RoundEntry>;
}

export default function TaskItemPanel({ item, rounds, task, navigate, focused, act }: {
  item: FlowItem; rounds: Dispatch[]; task: Overview; navigate: Navigate; focused?: { dispatchId?: string };
  act?: (intent: Intent) => void;
}) {
  const write = useTaskWrite(task.id);
  const [attempt, setAttempt] = useState<{ revision: number; error?: string }>();
  const current = attempt?.revision === item.revision ? attempt : undefined;
  const busy = !!current && !current.error;
  const completion = itemCompletion(item);
  const progress = task.visibility === "normal" && task.status === "active" && item.status === "active"
    ? item.progress : undefined;
  const editable = !rounds.some(unresolved) && item.status !== "review" && !item.blocked;
  const reopen = item.status === "completed" || item.status === "cancelled";
  const editLabel = reopen ? "重新打开事项" : "更新事项";
  const lead = task.lead_session_id;
  const history = [...rounds].sort((a, b) => a.round - b.round);
  const complete = async () => {
    if (busy || !editable || reopen || !act) return;
    // Keep this revision locked until the refreshed item arrives.
    const { revision } = item;
    setAttempt({ revision });
    try {
      await write({ kind: "item_update", item_id: item.id, revision, status: "completed" });
    } catch (e) {
      setAttempt(previous => previous?.revision === revision ? { revision, error: String(e) || "更新事项失败" } : previous);
    }
  };
  return <div className="task-inspector flow-fields" role="region" aria-label="事项详情">
    <header>
      <h3 className="flow-wrap" tabIndex={-1}>{item.title}</h3>
      <div className="flow-meta">
        <span className="task-state" data-state={itemStatus[item.status]}>{itemStatus[item.status]}</span>
        {item.blocked && <span className="task-state" data-state="受阻">受阻</span>}
        {completion && <span>{completion}</span>}
        {act && editable && <div className="flow-buttons" role="group" aria-label="事项操作">
          <Action disabled={busy} label={editLabel} icon={reopen ? "undo" : "edit"} onClick={() => act({ type: "edit", task, item })} />
          {!reopen && <Action disabled={busy} label="完成自办事项" icon="check" onClick={complete} />}
        </div>}
        {(item.status === "review" || item.blocked) && <>
          <span>{item.status === "review" ? "由负责会话验收或打回" : "已向负责会话求助"}</span>
          {lead && <Action label="前往负责会话" icon="chat" onClick={() => navigate({ view: "session", sessionId: lead })} />}
        </>}
      </div>
    </header>
    {progress && <section className="round-text" aria-label="最新进度">
      <div className="flow-meta">
        <b><Icon name="pulse" />最新进度</b>
        <Timestamp value={progress.updated_at} />
      </div>
      <TextPreview key={progress.updated_at} body={progress.message} label="进度" />
    </section>}
    {current?.error && <Notice>{current.error}</Notice>}
    {!!rounds.length && <DetailSection variant="row" sectionId="item-rounds" label="执行轮次"
      title={<><Icon name="clock" />执行轮次（{rounds.length}）</>}>
      <ol className="execution-rounds">{history.map((d, index) => <Round key={d.id} d={d} item={item} task={task} navigate={navigate}
        defaultOpen={index === history.length - 1 && !focused?.dispatchId && !!(d.instruction || d.replies?.length || d.supplements?.length)}
        focused={d.id === focused?.dispatchId ? focused : undefined} />)}</ol>
    </DetailSection>}
  </div>;
}
