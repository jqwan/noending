import { useEffect, useState } from "react";
import { api } from "../../api";
import { ActionDialog, ReadFailure } from "../../components/ActionDialog";
import AgentToolIcon from "../../components/AgentToolIcon";
import { DetailLoading } from "../../components/DetailSection";
import DialogActions from "../../components/DialogActions";
import { AGENT_TOOL_LABELS, type AgentTool } from "../../types";

export default function DispatchToolsDialog({ tools, onClose }: { tools: AgentTool[]; onClose: () => void }) {
  const [saved, setSaved] = useState<AgentTool[] | null>(null);
  const [draft, setDraft] = useState<AgentTool[] | null>(null);
  const [error, setError] = useState("");
  const [attempt, setAttempt] = useState(0);

  useEffect(() => {
    let current = true;
    setError("");
    api.getDispatchTools().then(
      result => { if (current) setSaved(result); },
      reason => { if (current) setError(String(reason)); },
    );
    return () => { current = false; };
  }, [attempt]);

  const selected = draft ?? saved;
  return <ActionDialog title="派工顺序" onClose={onClose}>{({ busy, onCancel, run }) => {
    if (error) return <ReadFailure message={error} retry={() => setAttempt(attempt + 1)} />;
    if (!selected) return <DetailLoading>正在读取派工顺序…</DetailLoading>;

    const rows = [...selected, ...tools.filter(tool => !selected.includes(tool))];
    const move = (index: number, target: number) => {
      const next = [...selected];
      [next[index], next[target]] = [next[target], next[index]];
      setDraft(next);
    };

    return <>
      <p className="muted small agent-model-help">先复用空闲会话，再续接，最后新建。每一步只按勾选顺序尝试。全部留空时，默认工具优先，再尝试其他已启用工具。</p>
      <div className="agent-model-candidate-list">
        {rows.map((tool, index) => {
          const name = AGENT_TOOL_LABELS[tool];
          const checked = index < selected.length;
          return <div className="agent-model-candidate" key={tool}>
            <label className="agent-model-candidate-name">
              <input type="checkbox" checked={checked} disabled={busy} aria-label={name}
                onChange={() => setDraft(checked ? selected.filter(item => item !== tool) : [...selected, tool])} />
              {checked && <span className="small muted">{index + 1}.</span>}
              <AgentToolIcon agent={tool} size={16} />
              {name}
            </label>
            {checked && <div className="agent-model-candidate-actions">
              <button type="button" className="btn ghost small" aria-label={`上移 ${name}`} disabled={busy || index === 0}
                onClick={() => move(index, index - 1)}>上移</button>
              <button type="button" className="btn ghost small" aria-label={`下移 ${name}`} disabled={busy || index === selected.length - 1}
                onClick={() => move(index, index + 1)}>下移</button>
            </div>}
          </div>;
        })}
      </div>
      <DialogActions>
        <button type="button" className="btn ghost" disabled={busy || !selected.length} onClick={() => setDraft([])}>恢复默认</button>
        <button type="button" className="btn" disabled={busy} onClick={onCancel}>取消</button>
        <button type="button" className="btn primary" disabled={busy || selected.join() === saved?.join()}
          onClick={() => run(async () => { await api.setDispatchTools(selected); })}>{busy ? "保存中…" : "保存"}</button>
      </DialogActions>
    </>;
  }}</ActionDialog>;
}
