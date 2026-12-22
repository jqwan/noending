import { ActionDialog } from "../../components/ActionDialog";
import DialogActions from "../../components/DialogActions";
import type { WorkstreamCardData } from "../../types";
import { useTaskWrite } from "./taskSpace";
import { clearWorkstreamCardsCache } from "./useWorkstreamCards";

export default function ArchiveTaskDialog({ task, onClose, onArchived }: {
  task: WorkstreamCardData;
  onClose: () => void;
  onArchived?: () => void;
}) {
  const write = useTaskWrite(task.id);
  const archive = async () => {
    await write({ kind: "task_update", version: task.version, visibility: "archived" });
    clearWorkstreamCardsCache();
    onArchived?.();
  };
  return <ActionDialog title="归档任务？" onClose={onClose}>{({ busy, onCancel, run }) => <>
    <p className="detail-description">归档「{task.title}」会撤销待发调度。已经发出的指令可能仍在执行。</p>
    <p className="small muted">事项和历史记录会保留。取消归档不会重新派工。</p>
    <DialogActions>
      <button className="btn" onClick={onCancel} disabled={busy}>取消</button>
      <button className="btn primary" onClick={() => run(archive)} disabled={busy}>{busy ? "归档中…" : "归档"}</button>
    </DialogActions>
  </>}</ActionDialog>;
}
