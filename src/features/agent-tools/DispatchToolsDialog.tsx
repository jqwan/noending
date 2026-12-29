import { useEffect, useRef, useState, type PointerEvent } from "react";
import { api } from "../../api";
import { ReadFailure } from "../../components/ActionDialog";
import { Modal, submitsOnEnter } from "../../components/common";
import CustomSelect from "../../components/CustomSelect";
import Notice from "../../components/Notice";
import AgentToolIcon from "../../components/AgentToolIcon";
import { DetailLoading } from "../../components/DetailSection";
import DialogActions from "../../components/DialogActions";
import Icon from "../../components/Icon";
import { AGENT_TOOL_LABELS, type AgentTool, type DispatchModel, type DispatchToolSettings } from "../../types";
import { toolStatusResource } from "./agentToolsCache";
import { useAgentRuntime } from "./useAgentRuntime";

type Row = DispatchToolSettings;
const tools: AgentTool[] = ["codex", "claude_code", "antigravity", "pi"];
const identity = (row: Row) => JSON.stringify([row.agent, row.provider, row.model]);

// Match Pi's provider/model shorthand without conflating different providers.
function sameModel(row: Row, choice: DispatchModel) {
  if (row.provider === choice.provider) return row.model === choice.model;
  if (row.agent !== "pi" || row.model === null) return false;
  return (row.provider === null && row.model === choice.provider + "/" + choice.model)
    || (choice.provider === null && choice.model === row.provider + "/" + row.model);
}

function invalidId(choice: DispatchModel) {
  return [choice.model, choice.provider].some(id => id && /^-|\p{Cc}/u.test(id));
}

const label = (m: Pick<Row, "model" | "provider">) => m.model === null ? "沿用原模型" :
  m.provider ? m.provider + " / " + m.model : m.model;

// Never interpret a missing or old nested setting as an unrestricted tool.
function complete(rows: Row[]) {
  return rows.every(row => tools.includes(row.agent) && (row.model === null || !!row.model?.trim()))
    && tools.every(agent => {
      const group = rows.filter(row => row.agent === agent);
      return group.length > 0 && (group.length === 1 || group.every(row => row.model !== null));
    }) && new Set(rows.map(identity)).size === rows.length;
}

function move<T>(rows: T[], from: number, to: number) {
  const next = rows.slice();
  next.splice(to, 0, ...next.splice(from, 1));
  return next;
}

type Order = { index: number; size: number; reorder: (to: number) => void };

// Pointer capture also works in webviews where native file drops own HTML drag events.
function OrderHandle({ name, index, size, reorder }: Order & { name: string }) {
  const drag = useRef<{ pointer: number; rows: HTMLElement[]; target: number }>();
  const start = (event: PointerEvent<HTMLButtonElement>) => {
    if (event.button !== 0 || !event.isPrimary) return;
    const handle = event.currentTarget;
    const row = handle.closest<HTMLElement>("[data-order-row]")!;
    const rows = Array.from(row.parentElement!.querySelectorAll<HTMLElement>(":scope > [data-order-row]"));
    handle.setPointerCapture(event.pointerId);
    row.classList.add("sorting");
    drag.current = { pointer: event.pointerId, rows, target: index };
  };
  const update = (event: PointerEvent<HTMLButtonElement>) => {
    const current = drag.current;
    if (!current || current.pointer !== event.pointerId) return;
    const { rows, target } = current;
    const next = rows.findIndex(element => {
      const bounds = element.getBoundingClientRect();
      return event.clientY >= bounds.top && event.clientY <= bounds.bottom;
    });
    if (next < 0 || next === target) return;
    rows[target].classList.remove("insert-before", "insert-after");
    current.target = next;
    if (next !== index) rows[next].classList.add(next < index ? "insert-before" : "insert-after");
  };
  const finish = (event: PointerEvent<HTMLButtonElement>) => {
    const current = drag.current;
    if (!current || current.pointer !== event.pointerId) return;
    drag.current = undefined;
    const { rows, target } = current;
    rows[index].classList.remove("sorting");
    rows[target].classList.remove("insert-before", "insert-after");
    if (event.type === "pointerup" && target !== index) reorder(target);
  };
  return <button type="button" className="btn ghost icon-button small dispatch-grip"
    title="拖动或按 ↑ ↓ 排序" aria-label={`拖动 ${name}`} aria-keyshortcuts="ArrowUp ArrowDown"
    onPointerDown={start} onPointerMove={update} onPointerUp={finish} onPointerCancel={finish}
    onLostPointerCapture={finish} onKeyDown={event => {
      if (drag.current || (event.key !== "ArrowUp" && event.key !== "ArrowDown")) return;
      event.preventDefault();
      const to = index + (event.key === "ArrowUp" ? -1 : 1);
      if (to < 0 || to >= size) return;
      const handle = event.currentTarget;
      reorder(to);
      requestAnimationFrame(() => {
        if (document.activeElement === handle) handle.scrollIntoView?.({ block: "nearest" });
      });
    }}><Icon name="list" /></button>;
}

function ModelPicker({ agent, rows, add, cancel, manual }: {
  manual: boolean;
  agent: AgentTool;
  rows: Row[];
  add: (model: DispatchModel) => void;
  cancel: () => void;
}) {
  const { settings, options, loading, error, refresh } = useAgentRuntime(agent, !manual);
  const [query, setQuery] = useState("");
  const [model, setModel] = useState("");
  const [provider, setProvider] = useState("");
  useEffect(() => { if (!manual && settings?.detected) void refresh(); }, [settings, refresh, manual]);

  const siblings = rows.filter(other => other.agent === agent);
  const selected = (choice: DispatchModel) => siblings.some(other => sameModel(other, choice));
  const term = query.trim().toLowerCase();
  const catalog = new Map<string, DispatchModel>();
  for (const item of options?.models ?? []) {
    const choice = { model: item.id.trim(), provider: agent === "pi" ? item.provider?.trim() || null : null };
    const key = JSON.stringify([choice.provider, choice.model]);
    if (choice.model && !invalidId(choice) && !selected(choice) && label(choice).toLowerCase().includes(term)) {
      catalog.set(key, choice);
    }
  }
  const typed = { model: model.trim(), provider: provider.trim() || null };
  const warning = invalidId(typed) ? "标识不能以短横线开头或包含控制字符。" :
    selected(typed) ? "此型号已在列表中。" : "";
  const submit = () => {
    if (typed.model && !warning) add(typed);
  };
  return manual ? <>
    <div className="dispatch-manual" onKeyDown={event => {
      if (submitsOnEnter(event)) { event.preventDefault(); submit(); }
    }}>
      {agent === "pi" && <input className="input" type="text" placeholder="供应商（可选）"
        aria-label="供应商" value={provider} onChange={e => setProvider(e.target.value)} />}
      <input className="input" type="text" aria-label="模型标识" placeholder="模型标识"
        value={model} onChange={e => setModel(e.target.value)} />
    </div>
    {warning && <p role="status" className="small warning">{warning}</p>}
    <DialogActions>
      <button type="button" className="btn ghost" onClick={cancel}>取消</button>
      <button className="btn primary" type="button" disabled={!typed.model || !!warning} onClick={submit}>添加</button>
    </DialogActions>
  </> : <>
    <div className="dispatch-catalog-bar">
      <input className="input" type="search" aria-label="筛选模型" placeholder="筛选模型" value={query} onChange={e => setQuery(e.target.value)} />
      <button className="btn ghost small icon-button" type="button" title="刷新模型目录" aria-label="刷新模型目录"
        disabled={!settings || loading} onClick={() => void refresh(true)}><Icon name="refresh" className={loading ? "spinning" : ""} /></button>
    </div>
    {error && <Notice>{error}</Notice>}
    <div className="dispatch-catalog">
      {Array.from(catalog, ([key, choice]) => <button key={key} className="btn ghost small" type="button"
        title={label(choice)} onClick={() => add(choice)}>
        <Icon name="plus" /><span className="truncate">{label(choice)}</span>
      </button>)}
      {!catalog.size && !error && <span className="small muted">{loading ? "正在读取模型目录…" :
        query ? "没有匹配的模型" : options?.models.length ? "已全部添加" : "暂无模型目录，可手动输入"}</span>}
    </div>
  </>;
}

export default function DispatchToolsDialog({ onClose }: { onClose: () => void }) {
  const status = toolStatusResource.useValue("agent-tools");
  const [rows, setRows] = useState<Row[]>([]);
  const [picker, setPicker] = useState<"catalog" | "manual">();
  const [agent, setAgent] = useState<AgentTool>("codex");
  const [busy, setBusy] = useState(false);
  const [saveError, setSaveError] = useState("");
  const [announcement, setAnnouncement] = useState("");
  const [error, setError] = useState("");
  const [attempt, setAttempt] = useState(0);
  const [dirty, setDirty] = useState(false);

  useEffect(() => {
    let current = true;
    setError("");
    api.getDispatchSettings().then(result => {
      if (!current) return;
      if (!complete(result)) setError("派工设置不完整或型号重复，请重新读取。");
      else setRows(result);
    }, reason => { if (current) setError(String(reason)); });
    return () => { current = false; };
  }, [attempt]);

  const update = (next: Row[]) => { setRows(next); setDirty(true); };
  const add = (choice: DispatchModel) => {
    // The first choice replaces this tool's default. Later choices follow its last row.
    const next = rows.slice();
    const index = rows.map(row => row.agent).lastIndexOf(agent);
    const base = rows[index];
    const added = { ...base, ...choice };
    if (base.model === null) next[index] = added;
    else next.splice(index + 1, 0, added);
    update(next);
    setPicker(undefined);
  };
  const save = async () => {
    if (busy || !dirty) return;
    setBusy(true);
    setSaveError("");
    try {
      // Keep the old restriction in the draft until a specific choice is saved.
      await api.setDispatchSettings(rows.map(row => row.model === null ? row : { ...row, preserve_exclusions: false }));
      onClose();
    } catch (reason) {
      setSaveError(String(reason));
      setBusy(false);
    }
  };
  const closePicker = () => setPicker(undefined);
  return <>
    <Modal title="自动派工设置" onClose={onClose} closeDisabled={busy} actions={
      <button type="button" className="btn small" disabled={!rows.length || busy} aria-haspopup="dialog"
        onClick={() => setPicker("catalog")}><Icon name="plus" />添加模型</button>
    }>
      {error ? <ReadFailure message={error} retry={() => setAttempt(attempt + 1)} /> :
        !rows.length ? <DetailLoading>正在读取派工设置…</DetailLoading> : <>
          <p className="muted small dispatch-help">按顺序匹配模型，同一型号优先复用空闲终端。</p>
          <fieldset disabled={busy} className="dispatch-settings" aria-label="工具与模型优先级">
            {rows.map((row, index) => {
              const tool = AGENT_TOOL_LABELS[row.agent];
              const name = row.model === null ? tool : `${tool} · ${label(row)}`;
              const entry = status?.[row.agent];
              const unavailable = entry && (!entry.detected ? "未安装" : !entry.launch_enabled ? "启动已停用" : null);
              const last = !rows.some(other => other !== row && other.agent === row.agent);
              const change = (fields: Partial<Row>) => update(rows.map(r => r === row ? { ...row, ...fields } : r));
              return <div key={identity(row)} data-order-row className="dispatch-row">
                <div className="dispatch-line">
                  <label title={unavailable ? `${name} · ${unavailable}` : name}>
                    <input type="checkbox" aria-label={name} checked={row.enabled}
                      onChange={() => change({ enabled: !row.enabled })} />
                    <AgentToolIcon agent={row.agent} size={16} />
                    <span className="truncate">{label(row)}</span>
                  </label>
                  {row.model !== null && <button type="button" className="btn ghost icon-button small"
                    aria-label={last ? `${tool} 改为沿用原模型` : `移除 ${name}`}
                    title={last ? "恢复默认，沿用原模型" : "移除型号"}
                    onClick={() => last ? change({ model: null, provider: null }) : update(rows.filter(r => r !== row))}>
                    <Icon name={last ? "undo" : "close"} />
                  </button>}
                  <OrderHandle name={name} index={index} size={rows.length} reorder={to => {
                    update(move(rows, index, to));
                    setAnnouncement(`${name} 已移至第 ${to + 1} 位`);
                  }} />
                </div>
                {row.model === null && row.preserve_exclusions && <p className="small muted dispatch-legacy">
                  仍按旧设置排除禁用和未知型号。<button type="button" className="link small"
                    onClick={() => change({ preserve_exclusions: false })}>清除旧限制</button>
                </p>}
              </div>;
            })}
          </fieldset>
          <span className="sr-only" aria-live="polite">{announcement}</span>
          {saveError && <Notice>{saveError}</Notice>}
          <DialogActions>
            {!rows.some(row => row.enabled) && <span role="status" className="small warning dispatch-hint">
              保存后将关闭本机自动派工
            </span>}
            <button className="btn ghost" type="button" disabled={busy} onClick={onClose}>取消</button>
            <button className="btn primary" type="button" disabled={!dirty || busy}
              onClick={save}>{busy ? "保存中…" : "保存"}</button>
          </DialogActions>
        </>}
    </Modal>
    {picker && <Modal title="添加模型" onClose={closePicker}>
      <div className="dispatch-picker">
        <CustomSelect ariaLabel="运行工具" value={agent} prefix={<AgentToolIcon agent={agent} size={16} />}
          options={tools.map(value => ({ value, label: AGENT_TOOL_LABELS[value], icon: <AgentToolIcon agent={value} size={16} /> }))}
          onChange={value => setAgent(value as AgentTool)} />
        <div className="settings-seg" role="group" aria-label="添加方式">
          <button type="button" className={picker === "catalog" ? "on" : ""} aria-pressed={picker === "catalog"}
            onClick={() => setPicker("catalog")}>模型目录</button>
          <button type="button" className={picker === "manual" ? "on" : ""} aria-pressed={picker === "manual"}
            onClick={() => setPicker("manual")}>手动输入</button>
        </div>
        <ModelPicker key={agent} agent={agent} rows={rows} add={add} cancel={closePicker} manual={picker === "manual"} />
      </div>
    </Modal>}
  </>;
}
