import { useCallback, useEffect, useRef, useState } from "react";
import { api } from "../../api";
import { DetailLoading } from "../../components/DetailSection";
import Notice from "../../components/Notice";
import CustomSelect from "../../components/CustomSelect";
import Icon from "../../components/Icon";
import { createPortal } from "react-dom";
import { Modal } from "../../components/common";
import type { AgentRuntimeDiscovery, AgentTool, DispatchModel, ModelAvailability } from "../../types";
import { AGENT_TOOL_LABELS } from "../../types";
import { useAgentRuntime } from "./useAgentRuntime";

function modelKey(model: DispatchModel) {
  return `${model.provider ?? ""}\u0000${model.model}`;
}

function modelName(model: ModelAvailability["choices"][number], catalog: AgentRuntimeDiscovery | null) {
  const found = catalog?.models.find(item => item.id === model.model && item.provider === model.provider);
  return found?.display_name || model.model || "工具默认模型";
}

type ModelState = ModelAvailability["choices"][number]["state"];
const priority: ModelState[] = ["available", "ready", "unknown", "unavailable"];
const statusLabels: Record<ModelState, string> = {
  available: "可用", ready: "已就绪", unknown: "未知", unavailable: "不可用",
};

function statusClass(state: ModelState) {
  if (state === "ready") return "badge accent";
  if (state === "available") return "badge success";
  if (state === "unavailable") return "badge warn";
  return "badge";
}

function checkedTime(seconds: number | null) {
  if (seconds == null || !Number.isFinite(seconds)) return "尚未核对";
  const date = new Date(seconds * 1000);
  return Number.isNaN(date.getTime()) ? "时间未知" : date.toLocaleString("zh-CN", { month: "numeric", day: "numeric", hour: "2-digit", minute: "2-digit" });
}

function quotaRemaining(quota: ModelAvailability["quotas"][number]) {
  const values = [
    quota.remaining_percent == null ? null : `${Math.round(quota.remaining_percent)}%`,
    quota.remaining_count == null ? null : `${quota.remaining_count}`,
  ].filter((value): value is string => value !== null);
  return values.length ? `剩余 ${values.join(" · ")}` : quota.allowed === true ? "可用" : quota.allowed === false ? "受限" : "剩余情况未知";
}

export function ModelAvailabilityTool({ agent }: { agent: AgentTool }) {
  const [availability, setAvailability] = useState<ModelAvailability | null>(null);
  const [draft, setDraft] = useState<DispatchModel[]>([]);
  const [dirty, setDirty] = useState(false);
  const [loading, setLoading] = useState(true);
  const [refreshing, setRefreshing] = useState(false);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState("");
  const [editing, setEditing] = useState(false);
  const [manualOpen, setManualOpen] = useState(false);
  const [manualModel, setManualModel] = useState("");
  const [manualProvider, setManualProvider] = useState("");
  const [editError, setEditError] = useState("");
  const request = useRef(0);
  const runtime = useAgentRuntime(agent, editing);
  const { options: catalog, loading: catalogLoading, error: catalogError } = runtime;

  const load = useCallback(async (refresh = false) => {
    const token = ++request.current;
    if (refresh) setRefreshing(true); else setLoading(true);
    setError("");
    try {
      const result = await api.getModelAvailability(agent, refresh);
      if (request.current === token) {
        setAvailability(result);
      }
    } catch (reason) {
      if (request.current === token) setError(String(reason));
    } finally {
      if (request.current === token) { setLoading(false); setRefreshing(false); }
    }
  }, [agent]);

  useEffect(() => {
    void load();
    return () => { request.current++; };
  }, [load]);

  async function save() {
    if (!dirty || saving || loading || refreshing) return;
    const token = ++request.current;
    setSaving(true);
    setError("");
    try {
      const result = await api.setDispatchModels(agent, draft);
      if (request.current === token) {
        setAvailability(result);
        setDraft(result.models);
        setEditError("");
        setEditing(false);
        setDirty(false);
      }
    } catch (reason) {
      if (request.current === token) setError(String(reason));
    } finally {
      if (request.current === token) setSaving(false);
    }
  }

  function addCandidate(candidate: DispatchModel) {
    const normalized = { model: candidate.model.trim(), provider: candidate.provider?.trim() || null };
    if (!normalized.model) {
      setEditError("请填写模型名称。");
      return;
    }
    if (draft.some(model => modelKey(model) === modelKey(normalized))) {
      setEditError("该模型已在候选列表中。");
      return;
    }
    setDraft(models => [...models, normalized]);
    setDirty(true);
    setEditError("");
    return true;
  }

  function moveCandidate(index: number, direction: -1 | 1) {
    const destination = index + direction;
    if (destination < 0 || destination >= draft.length) return;
    setDraft(models => {
      const next = [...models];
      [next[index], next[destination]] = [next[destination], next[index]];
      return next;
    });
    setDirty(true);
  }

  const name = AGENT_TOOL_LABELS[agent];

  if (!availability) return loading ? <DetailLoading>正在读取模型状态…</DetailLoading> :
    <Notice role="alert">{error} <button className="btn ghost small" onClick={() => void load()}>重试</button></Notice>;

  const choices = availability.choices;
  const first = priority.map(state => choices.find(choice => choice.state === state)).find(Boolean);
  const label = first && [first.provider, modelName(first, catalog)].filter(Boolean).join(" / ");
  const refresh = <button type="button" className="btn ghost small icon-button"
    aria-label={`刷新 ${name} 模型可用性`} disabled={refreshing || saving}
    title={`刷新模型可用性 · ${checkedTime(availability.checked_at)}`} onClick={() => void load(true)}>
    <Icon name="refresh" className={refreshing ? "spinning" : ""} />
  </button>;
  const openEditor = () => {
    setDraft(availability.models);
    setDirty(false);
    setManualOpen(false);
    setManualModel("");
    setManualProvider("");
    setEditError("");
    setEditing(true);
  };

  return <div className="agent-model-summary" role="group" aria-label={`${name} 模型可用性`}>
    <div className="agent-model-line">
      <button className="agent-model-toggle board-card-open" aria-haspopup="dialog"
        aria-label={`${name} · 派工候选模型`} title={`${label || name} · 查看额度与派工候选模型`} onClick={openEditor}>
        <Icon name="sliders" />
        <span className="truncate">{label || "派工候选模型"}</span>
        {choices.length > 1 && <span className="muted small">+{choices.length - 1}</span>}
      </button>
      {first && <span className={statusClass(first.state)} title={first.reason ??
        (first.state === "unknown" ? "状态未知，仍可尝试" : undefined)}>{statusLabels[first.state]}</span>}
      {!editing && refresh}
    </div>
    {first?.reason && <span className="muted small">{first.reason}</span>}
    {availability.quotas.slice(0, 2).map((q, index) => {
      const title = [q.group, q.window, quotaRemaining(q), q.reset_at && `重置 ${checkedTime(q.reset_at)}`].filter(Boolean).join(" · ");
      return <div className="agent-quota-inline small" key={index} title={title}>
        <span className="truncate">{q.group === name ? q.window : `${q.group} · ${q.window}`}</span>
        {q.remaining_percent != null && <progress max="100" value={q.remaining_percent} aria-label={`${q.group} ${q.window} 剩余比例`} />}
        <span>{quotaRemaining(q)}</span>
      </div>;
    })}
    {availability.quotas.length > 2 && <button className="link small" onClick={openEditor}>全部 {availability.quotas.length} 项额度</button>}
    {availability.note && availability.note !== first?.reason && <span className="muted small agent-model-note">{availability.note}</span>}
    {!availability.checked_at && !availability.note && (agent === "codex" || agent === "antigravity") &&
      <button type="button" className="link small" disabled={refreshing || saving} onClick={() => void load(true)}>
        {refreshing ? "读取中…" : "读取剩余额度"}
      </button>}
    {!editing && error && <Notice role="alert">{error}</Notice>}
    {editing && createPortal(<Modal title={`${name} · 派工候选模型`} closeDisabled={saving} onClose={() => setEditing(false)}>
      <div className="agent-model-breakdown">
        <div className="agent-model-line">
          <strong>模型可用性</strong>
          {availability.checked_at != null && <span className="muted small">{checkedTime(availability.checked_at)} 更新</span>}
          {refresh}
        </div>
        {error && <Notice role="alert">{error}</Notice>}
        {availability.choices.map(choice => <div key={JSON.stringify([choice.provider, choice.model])}>
          <div className="agent-model-line">
            <span>{modelName(choice, catalog)}{choice.provider && <span className="muted"> · {choice.provider}</span>}</span>
            <span className={statusClass(choice.state)}>{statusLabels[choice.state]}</span>
          </div>
          {choice.reason && <div className="muted small">{choice.reason}</div>}
        </div>)}
        {availability.quotas.map((quota, index) => <div className="agent-quota" key={index}>
          <div className="agent-model-line small">
            <span title={quota.model ?? undefined}>{quota.group} · {quota.window}</span>
            <span className="muted">{quotaRemaining(quota)}{quota.reset_at != null && ` · 重置 ${checkedTime(quota.reset_at)}`}</span>
          </div>
          {quota.remaining_percent != null && <progress max="100" value={quota.remaining_percent}
            aria-label={`${quota.group} ${quota.window} 剩余比例`} />}
        </div>)}
        {availability.note && <span className="muted small">{availability.note}</span>}
      </div>
      <div>
        {dirty && <span className="muted small">有未保存更改</span>}
        <p className="muted small agent-model-help">优先选择可用模型，其次是已就绪、未知。同级按列表顺序选择，跳过不可用模型。</p>
        {draft.length ? <div className="agent-model-candidate-list" aria-label="候选模型顺序">
          {draft.map((candidate, index) => <div className="agent-model-candidate" key={modelKey(candidate)}>
            <div className="agent-model-candidate-name">
              <span className="small muted">{index + 1}.</span>
              <span>{candidate.model}</span>
              {candidate.provider && <span className="badge">{candidate.provider}</span>}
            </div>
            <div className="agent-model-candidate-actions">
              <button type="button" className="btn ghost small" aria-label={`上移 ${candidate.model}`} disabled={saving || index === 0}
                onClick={() => moveCandidate(index, -1)}>上移</button>
              <button type="button" className="btn ghost small" aria-label={`下移 ${candidate.model}`} disabled={saving || index === draft.length - 1}
                onClick={() => moveCandidate(index, 1)}>下移</button>
              <button type="button" className="btn ghost small" aria-label={`删除 ${candidate.model}`} disabled={saving}
                onClick={() => { setDraft(models => models.filter((_, itemIndex) => itemIndex !== index)); setDirty(true); }}>删除</button>
            </div>
          </div>)}
        </div> : <p className="detail-empty">当前跟随工具默认模型。</p>}

        <div className="agent-model-add-controls">
          {catalogError && <Notice role="alert">{catalogError}</Notice>}
          {catalog?.models.length ? <div className="dialog-field">
            <CustomSelect value="" placeholder="从模型目录添加" disabled={saving || catalogLoading}
              options={catalog.models.map((model, index) => ({
                value: String(index),
                label: (model.display_name || model.id) + (model.provider ? ` · ${model.provider}` : ""),
              }))}
              onChange={value => {
                const model = catalog.models[Number(value)];
                addCandidate({ model: model.id, provider: agent === "pi" ? model.provider : null });
              }} />
          </div> : <span className="small muted">可读取模型目录或手动添加。</span>}
          <div className="agent-model-add-row">
            <button type="button" className="btn ghost small" disabled={catalogLoading || saving}
              aria-label="刷新模型目录" onClick={() => void runtime.refresh(true)}>{catalogLoading ? "读取中…" : "刷新模型目录"}</button>
            <button type="button" className="btn ghost small" aria-expanded={manualOpen}
              disabled={saving} onClick={() => setManualOpen(open => !open)}>手动添加模型</button>
          </div>
          {manualOpen && <div className="agent-model-manual-form">
            <label className="dialog-field">
              <span>模型名称</span>
              <input type="text" aria-label="手动模型名称" value={manualModel} disabled={saving}
                onChange={event => setManualModel(event.target.value)} placeholder="输入模型名称" />
            </label>
            {agent === "pi" && <label className="dialog-field">
              <span>供应商（可选）</span>
              <input type="text" aria-label="手动模型供应商" value={manualProvider} disabled={saving}
                onChange={event => setManualProvider(event.target.value)} placeholder="输入供应商标识" />
            </label>}
            <button type="button" className="btn small" disabled={saving || !manualModel.trim()}
              onClick={() => {
                if (addCandidate({ model: manualModel, provider: agent === "pi" ? manualProvider : null })) {
                  setManualModel(""); setManualProvider(""); setManualOpen(false);
                }
              }}>添加手动模型</button>
          </div>}
          {editError && <span role="alert" className="small warning">{editError}</span>}
        </div>
        <div className="agent-model-save-row">
          {draft.length > 0 && <button type="button" className="btn ghost small" disabled={saving}
            onClick={() => { setDraft([]); setDirty(true); }}>跟随工具默认</button>}
          <button type="button" className="btn primary small" disabled={!dirty || saving || refreshing}
            aria-label="保存候选模型" onClick={() => void save()}>{saving ? "保存中…" : "保存"}</button>
        </div>
      </div>
    </Modal>, document.body)}
  </div>;
}
