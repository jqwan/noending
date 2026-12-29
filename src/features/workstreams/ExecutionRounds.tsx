import { useId, useLayoutEffect, useState, type ReactNode } from "react";
import { DetailListRow, useDetailSectionControls } from "../../components/DetailSection";
import { taskDate } from "../../taskDate";
import { dispatchIssue, dispatchStatus, dispatchTarget, waitingForRuntime, needsStopCheck, roundStatus, stopVerified, type DispatchState, type TaskItem } from "../../taskLabels";
import "./ExecutionRounds.css";

type Round = DispatchState & { id: string; round: number; created_at?: string };

export function RoundEntry({ round, item, executor, action, reveal, defaultOpen = false, children }: {
  round: Round;
  item: TaskItem;
  executor?: ReactNode;
  action?: ReactNode;
  defaultOpen?: boolean;
  reveal?: { dispatchId?: string };
  children?: ReactNode;
}) {
  const id = useId();
  const [open, setOpen] = useState(defaultOpen);
  const section = useDetailSectionControls();
  // Only an explicit jump should undo the user's collapse, never a polling refresh.
  useLayoutEffect(() => {
    if (reveal) {
      setOpen(true);
      section?.expand();
    }
  }, [reveal]);

  const state = roundStatus(round, item);
  const detail = dispatchStatus(round);
  const issue = dispatchIssue(round, item);
  const time = round.created_at && taskDate(round.created_at);
  const label = `第 ${round.round} 轮`;
  return <li data-round={round.id} data-state={state} tabIndex={reveal ? -1 : undefined}>
    <DetailListRow
      title={<span className="round-heading"><span>{label}</span><span className="round-state">{state}</span></span>}
      description={<span className="round-meta">{executor}
        {round.launch_model && <span title="派工模型">{round.launch_model}</span>}
        {time && <time dateTime={round.created_at} title={time}>{time.replace(/^\d{4}-/, "")}</time>}
      </span>}
      openLabel={`${label}，${state}，执行详情`} disclosure={{ expanded: open, controls: id }}
      onOpen={() => setOpen(value => !value)} actions={action} />
    {issue && <div className="round-warning">{waitingForRuntime(round) ? `${issue} · 恢复后自动分配` : `异常 · ${issue}`}</div>}
    {round.delivery === "uncertain" && !stopVerified(round) &&
      <div className="round-warning">送达情况不明，请核实原会话，勿重复发送。</div>}
    {needsStopCheck(round) && <div className="round-warning">改派前请核实原执行已停止。</div>}
    <div id={id} className="round-content" hidden={!open}>
      {detail !== state && <div className="round-delivery">{detail}</div>}
      {round.delivery === "failed" && <div className="round-warning">请由负责会话核实后重新调度。</div>}
      {open && children}
    </div>
  </li>;
}

// Linked and mobile task data contain public status only. Do not fetch private mail.
export function SharedRounds({ rounds, item }: { rounds?: Round[]; item: TaskItem }) {
  if (!rounds?.length) return null;
  return <ol className="execution-rounds" aria-label="执行轮次">
    {rounds.map(d => <RoundEntry key={d.id} round={d} item={item} executor={d.target_session_id &&
      <span title={d.target_session_id}>{dispatchTarget(d.target_session_id)}</span>}>
      {d.created_at && <time dateTime={d.created_at}>发起时间 · {taskDate(d.created_at)}</time>}
      {d.target_session_id && <span className="round-address">{d.target_session_id}</span>}
    </RoundEntry>)}
  </ol>;
}
