import { useEffect, useState, type PointerEvent } from "react";
import { api } from "../../api";
import { ActionDialog, ReadFailure } from "../../components/ActionDialog";
import AgentToolIcon from "../../components/AgentToolIcon";
import { DetailLoading } from "../../components/DetailSection";
import DialogActions from "../../components/DialogActions";
import Icon from "../../components/Icon";
import { AGENT_TOOL_LABELS, type AgentTool, type DispatchModel, type DispatchToolSettings } from "../../types";
import { toolStatusResource } from "./agentToolsCache";
import { useAgentRuntime } from "./useAgentRuntime";

type Row = DispatchToolSettings & { automatic: boolean };
const identity = (m: DispatchModel) => JSON.stringify([m.provider, m.model]);
const label = (m: DispatchModel) => m.provider ? m.provider + " / " + m.model : m.model;
function move<T>(rows: T[], from: number, to: number) {
  const next = rows.slice();
  next.splice(to, 0, ...next.splice(from, 1));
  return next;
}

type Order = { index: number; size: number; reorder: (to: number) => void };

// Pointer capture also works in webviews where native file drops own HTML drag events.
function OrderButtons({ name, index, size, reorder }: Order & { name: string }) {
  const drag = (event: PointerEvent<HTMLButtonElement>) => {
    if (event.button !== 0 || !event.isPrimary) return;
    const handle = event.currentTarget;
    const row = handle.closest<HTMLElement>("[data-order-row]")!;
    const rows = Array.from(row.parentElement!.querySelectorAll<HTMLElement>(":scope > [data-order-row]"));
    handle.setPointerCapture(event.pointerId);
    row.classList.add("sorting");
    let target = index;
    handle.onpointermove = e => {
      const next = rows.findIndex(element => {
        const bounds = element.getBoundingClientRect();
        return e.clientY >= bounds.top && e.clientY <= bounds.bottom;
      });
      if (next < 0 || next === target) return;
      rows[target].classList.remove("insert-before", "insert-after");
      target = next;
      if (target !== index) rows[target].classList.add(target < index ? "insert-before" : "insert-after");
    };
    handle.onlostpointercapture = () => {
      row.classList.remove("sorting");
      rows[target].classList.remove("insert-before", "insert-after");
      handle.onpointermove = handle.onpointerup = handle.onlostpointercapture = null;
    };
    handle.onpointerup = () => { if (target !== index) reorder(target); };
  };
  return <span className="dispatch-order">
    <button type="button" className="btn ghost icon-button small" aria-label={`上移 ${name}`} title="上移"
      disabled={index === 0} onClick={() => reorder(index - 1)}><Icon name="arrowUp" /></button>
    <button type="button" className="btn ghost icon-button small" aria-label={`下移 ${name}`} title="下移"
      disabled={index + 1 === size} onClick={() => reorder(index + 1)}><Icon name="arrowDown" /></button>
    <button type="button" className="btn ghost icon-button small dispatch-grip" tabIndex={-1} title="拖动排序"
      aria-label={`拖动 ${name}`} onPointerDown={drag} disabled={size < 2}><Icon name="list" /></button>
  </span>;
}

function Models({ row, change }: { row: Row; change: (row: Row) => void }) {
  const { agent, models, automatic } = row;
  const { settings, options, loading, error, refresh } = useAgentRuntime(agent);
  const [query, setQuery] = useState("");
  const [manual, setManual] = useState(false);
  const [model, setModel] = useState("");
  const [provider, setProvider] = useState("");
  const [warning, setWarning] = useState("");
  useEffect(() => { if (settings?.detected) void refresh(); }, [settings, refresh]);
  const select = (next: DispatchModel[]) => {
    change({ ...row, models: next, automatic: false });
    setWarning("");
  };
  const selected = new Set(models.map(identity));
  const catalog = new Map<string, DispatchModel>();
  for (const item of options?.models ?? []) {
    const choice = { model: item.id, provider: agent === "pi" ? item.provider : null };
    if (!selected.has(identity(choice)) && label(choice).toLowerCase().includes(query.trim().toLowerCase())) {
      catalog.set(identity(choice), choice);
    }
  }
  const add = () => {
    const choice = { model: model.trim(), provider: provider.trim() || null };
    if (!choice.model) return;
    if (selected.has(identity(choice))) { setWarning("模型已勾选"); return; }
    select([...models, choice]);
    setModel(""); setProvider(""); setManual(false);
  };
  return <div className="dispatch-models">
    <div className="dispatch-default">
      <label><input type="checkbox" checked={automatic}
        onChange={() => change({ ...row, automatic: !automatic, models: [] })} />
        复用时沿用原模型，新建时跟随工具</label>
      {automatic && row.preserve_exclusions && <span className="small muted">仍按旧设置排除禁用和无法确认的型号。<button type="button" className="link small"
        onClick={() => change({ ...row, preserve_exclusions: false })}>清除旧限制</button></span>}
    </div>
    {models.length > 0 && <p className="small muted dispatch-order-hint">只复用下列模型。新建或换模型时，从上到下尝试。</p>}
    <div className="dispatch-picked">
      {models.map((m, index) => <div className="dispatch-line" key={identity(m)} data-order-row>
        <label><input type="checkbox" checked onChange={() => select(models.filter(v => v !== m))} />
          <span className="truncate" title={label(m)}>{label(m)}</span></label>
        <OrderButtons name={label(m)} index={index} size={models.length} reorder={to => select(move(models, index, to))} />
      </div>)}
    </div>
    <div className="dispatch-catalog-bar">
      <input className="input" type="search" aria-label="筛选模型" placeholder="筛选模型" value={query} onChange={e => setQuery(e.target.value)} />
      <button className="btn ghost small icon-button" type="button" title="刷新模型目录" aria-label="刷新模型目录"
        disabled={!settings || loading} onClick={() => void refresh(true)}><Icon name="refresh" className={loading ? "spinning" : ""} /></button>
      <button className="btn ghost small" type="button" aria-expanded={manual} onClick={() => setManual(!manual)}>手动添加</button>
    </div>
    {manual && <div className="dispatch-manual" onKeyDown={event => {
      if (event.key === "Enter" && !event.nativeEvent.isComposing && event.target instanceof HTMLInputElement) { event.preventDefault(); add(); }
    }}>
      {agent === "pi" && <input className="input" type="text" placeholder="供应商（可选）" aria-label="供应商" value={provider} onChange={e => setProvider(e.target.value)} />}
      <input className="input" type="text" aria-label="模型标识" placeholder="模型标识" value={model} onChange={e => setModel(e.target.value)} />
      <button className="btn small" type="button" disabled={!model.trim()} onClick={add}>添加</button>
      {warning && <span className="small muted">{warning}</span>}
    </div>}
    {error && <div className="small warning">{error}</div>}
    <div className="dispatch-catalog">
      {Array.from(catalog, ([key, choice]) => <label key={key}>
        <input type="checkbox" checked={false} onChange={() => select([...models, choice])} />
        <span className="truncate" title={label(choice)}>{label(choice)}</span>
      </label>)}
      {!catalog.size && !error && <span className="small muted">{loading ? "正在读取模型目录…" :
        query ? "没有匹配的模型" : options?.models.length ? "已全部勾选" : "暂无模型目录，可手动添加"}</span>}
    </div>
  </div>;
}

export default function DispatchToolsDialog({ onClose }: { onClose: () => void }) {
  const tools = toolStatusResource.useValue("agent-tools");
  const [rows, setRows] = useState<Row[]>([]);
  const [expanded, setExpanded] = useState<AgentTool>();
  const [error, setError] = useState("");
  const [attempt, setAttempt] = useState(0);
  const [dirty, setDirty] = useState(false);

  useEffect(() => {
    let current = true;
    setError("");
    api.getDispatchSettings().then(
      result => { if (current) setRows(result.map(r => ({ ...r, automatic: !r.models.length }))); },
      reason => { if (current) setError(String(reason)); },
    );
    return () => { current = false; };
  }, [attempt]);

  const update = (next: Row[]) => { setRows(next); setDirty(true); };
  const invalid = rows.find(r => !r.automatic && !r.models.length);
  const count = rows.filter(r => r.enabled).length;
  return <ActionDialog title="自动派工设置" onClose={onClose}>{({ busy, onCancel, run }) => {
    if (error) return <ReadFailure message={error} retry={() => setAttempt(attempt + 1)} />;
    if (!rows.length) return <DetailLoading>正在读取派工设置…</DetailLoading>;
    return <>
      <p className="muted small dispatch-help">先复用，再续接，最后新建。每一步按工具顺序尝试。展开工具可限定模型和调整顺序。</p>
      <fieldset disabled={busy} className="dispatch-settings" aria-label="工具与模型">
        {rows.map((row, index) => {
          const { agent, enabled, models } = row;
          const name = AGENT_TOOL_LABELS[agent];
          const open = expanded === agent;
          const change = (next: Row) => update(rows.map(r => r === row ? next : r));
          const entry = tools?.[agent];
          const unavailable = entry && (!entry.detected ? "未安装" : !entry.launch_enabled ? "启动已停用" : null);
          const summary = row.automatic ? (row.preserve_exclusions ? "沿用原模型 · 已有限制" : "沿用原模型") :
            models.length ? models.map(label).join(" → ") : "请选择模型";
          return <section key={agent} data-order-row className="dispatch-group" data-enabled={enabled}>
            <div className="dispatch-line">
              <input type="checkbox" aria-label={name} checked={enabled} onChange={() => change({ ...row, enabled: !enabled })} />
              <button className="dispatch-expand" type="button" aria-expanded={open} aria-label={`${name} 模型`}
                onClick={() => setExpanded(open ? undefined : agent)}>
                <AgentToolIcon agent={agent} size={16} /><strong>{name}</strong>
                <span className="small muted truncate" title={summary}>{unavailable ? unavailable + " · " : ""}{summary}</span>
                <Icon name={open ? "chevronDown" : "chevronRight"} />
              </button>
              <OrderButtons name={name} index={index} size={rows.length} reorder={to => update(move(rows, index, to))} />
            </div>
            {open && <Models row={row} change={change} />}
          </section>;
        })}
      </fieldset>
      <DialogActions>
        <span className="small muted dispatch-hint">{invalid ? `请为 ${AGENT_TOOL_LABELS[invalid.agent]} 选择模型或沿用原模型` :
          !count ? "未勾选工具，保存后无法自动派工" : `已勾选 ${count} 个工具`}</span>
        <button className="btn ghost" type="button" disabled={busy} onClick={onCancel}>取消</button>
        <button className="btn primary" type="button" disabled={!dirty || !!invalid || busy}
          onClick={() => run(() => api.setDispatchSettings(rows.map(({ automatic, ...row }) => row)))}>{busy ? "保存中…" : "保存"}</button>
      </DialogActions>
    </>;
  }}</ActionDialog>;
}
