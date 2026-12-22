import { TaskSession } from "./taskPeers";
import { DetailList, DetailListRow } from "../../components/DetailSection";
import type { Dispatch, Overview } from "./taskSpace";

// A failed link is not a reply. Only use the references supplied by task_get.
export default function ReconcileQueue({ task, open }: { task: Overview; open: (round: Dispatch) => void }) {
  const pending = task.reconcile_pending;
  if (!pending?.length) return null;
  const counts = new Map<string, number>();
  for (const { dispatch_id } of pending) counts.set(dispatch_id, (counts.get(dispatch_id) ?? 0) + 1);
  const rounds = new Map(task.dispatches.map(d => [d.id, d]));
  const titles = new Map(task.items.map(item => [item.id, item.title]));
  return <div className="flow-fields">
    <strong className="flow-warn">待核对回信（{pending.length}）</strong>
    <span className="small muted">回信尚未关联，请由负责会话核对。核对前不计入反馈。</span>
    <DetailList label="待核对轮次">
      {Array.from(counts, ([id, count]) => {
        const round = rounds.get(id);
        if (!round || !titles.has(round.item_id)) {
          return <DetailListRow key={id} title="暂时无法定位原轮次，请刷新任务" meta={count + " 封"} />;
        }
        return <DetailListRow key={id} title={titles.get(round.item_id)}
          description={<>第 {round.round} 轮 · <TaskSession projects={task.projects} address={round.target_session_id} /></>}
          meta={count + " 封"} onOpen={() => open(round)} />;
      })}
    </DetailList>
  </div>;
}
