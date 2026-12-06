import { useState } from "react";
import { ActionDialog, ReadFailure } from "../../components/ActionDialog";
import { SearchField } from "../../components/BoardToolbar";
import DialogActions from "../../components/DialogActions";
import { DetailLoading } from "../../components/DetailSection";
import DialogChoice from "../../components/DialogChoice";
import { useResourceRead } from "../../hooks/useResourceRead";
import { teamAgentsResource } from "../teams/teamResources";
import type { TeamAgent } from "../../types";

export default function WorkstreamAgentPicker({ initial, onClose, onConfirm }: {
  initial: TeamAgent[]; onClose: () => void;
  onConfirm: (selected: TeamAgent[], add: string[], remove: string[]) => void | Promise<void>;
}) {
  const { value, error, retry } = useResourceRead(teamAgentsResource, "agents");
  const [baseline] = useState(initial);
  const [selected, setSelected] = useState(initial);
  const [query, setQuery] = useState("");
  const candidates = value?.filter(agent => (!agent.archived || baseline.some(a => a.id === agent.id))
    && agent.name.toLocaleLowerCase().includes(query.trim().toLocaleLowerCase()));
  return <ActionDialog title="选择关联智能体" onClose={onClose}>{({ busy, onCancel, run }) => <>
    <div className="dialog-picker">
      <SearchField label="搜索智能体" placeholder="按名称搜索智能体" value={query} onChange={setQuery}
        disabled={busy} dialogAutoFocus />
      {error && <ReadFailure message={error} retry={retry} />}
      {!value && !error && <DetailLoading>正在读取智能体…</DetailLoading>}
      {candidates?.length === 0 && <p className="detail-empty">
        {query.trim() ? "没有匹配的智能体。" : "暂无可关联的智能体。"}
      </p>}
      {!!candidates?.length && <div className="dialog-picker-list" role="group" aria-label="可关联智能体" tabIndex={0}>
        {candidates.map(agent => {
          const checked = selected.some(item => item.id === agent.id);
          return <DialogChoice key={agent.id} icon="spark" name={agent.name} checked={checked} disabled={busy}
            status={agent.archived && <span className="badge">已归档</span>}
            onChange={() => setSelected(items => checked ? items.filter(item => item.id !== agent.id) : [...items, agent])} />;
        })}
      </div>}
    </div>
    <DialogActions>
      <span className="dialog-actions-leading muted small" role="status">已选 {selected.length} 个智能体</span>
      <button type="button" className="btn" disabled={busy} onClick={onCancel}>取消</button>
      <button type="button" className="btn primary" disabled={busy || !value} onClick={() => run(async () => {
        const add = selected.filter(a => !baseline.some(b => b.id === a.id)).map(a => a.id);
        const remove = baseline.filter(a => !selected.some(b => b.id === a.id)).map(a => a.id);
        await onConfirm(selected, add, remove);
      })}>{busy ? "保存中…" : "确定"}</button>
    </DialogActions>
  </>}</ActionDialog>;
}
