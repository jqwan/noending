import { TaskSession } from "../workstreams/taskPeers";
import { useState } from "react";
import type { Route } from "../../app/routes";
import { ReadFailure } from "../../components/ActionDialog";
import { DetailList, DetailListRow } from "../../components/DetailSection";
import { Modal } from "../../components/common";
import ReconcileQueue from "../workstreams/ReconcileQueue";
import { useSpaceQuery, type Overview } from "../workstreams/taskSpace";

interface Props {
  taskId: string;
  agentId: string;
  navigate: (route: Route) => void;
}

// Read only the selected task. The agent profile does not need a copy of every private letter.
export default function AgentTaskReplies(props: Props) {
  const [open, setOpen] = useState(false);
  return <>
    <button type="button" className="btn small ghost" onClick={() => setOpen(true)}>待处理回信</button>
    {open && <Modal title="待处理回信" onClose={() => setOpen(false)}>
      <PendingReplies {...props} />
    </Modal>}
  </>;
}

function PendingReplies({ taskId, agentId, navigate }: Props) {
  const { value, error, retry } = useSpaceQuery<Overview>(taskId, { kind: "task_get" });
  if (error) return <ReadFailure message={error} retry={retry} />;
  if (!value) return <p role="status">正在读取回信…</p>;
  if (value.owner_agent_id !== agentId || value.visibility !== "normal") {
    return <p>任务归属或状态已变更，请刷新名片。</p>;
  }
  const pending = value.dispatches.filter(d => d.active && d.feedback === "replied");
  if (!pending.length && !value.reconcile_pending?.length) return <p>这项任务暂无待处理回信。</p>;
  return <>
    <ReconcileQueue task={value} open={d =>
      navigate({ view: "workstream", workstreamId: taskId, itemId: d.item_id, dispatchId: d.id })} />
    {pending.length > 0 && <DetailList label="待处理轮次">
      {pending.map(d => <DetailListRow key={d.id}
        title={value.items.find(item => item.id === d.item_id)?.title ?? d.item_id}
        description={<>第 {d.round} 轮 · <TaskSession projects={value.projects} address={d.target_session_id} /></>}
        onOpen={() => navigate({ view: "workstream", workstreamId: taskId, itemId: d.item_id })} />)}
    </DetailList>}
  </>;
}
