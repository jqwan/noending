import { useCallback, useEffect, useRef, useState } from "react";
import { api } from "../../api";
import { DetailLoading } from "../../components/DetailSection";
import Notice from "../../components/Notice";
import { listen } from "@tauri-apps/api/event";
import Icon from "../../components/Icon";
import { createPortal } from "react-dom";
import { Modal } from "../../components/common";
import type { AgentTool, ModelAvailability } from "../../types";
import { AGENT_TOOL_LABELS } from "../../types";

type ModelState = ModelAvailability["choices"][number]["state"];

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

// The backend shares probes with dispatch. Re-read on completion or a verified
// turn, even if an older read is still in flight. Ignore late snapshots.
function useModelAvailability(agent: AgentTool) {
  const [availability, setAvailability] = useState<ModelAvailability>();
  const [refreshing, setRefreshing] = useState(false);
  const [error, setError] = useState("");
  const request = useRef(0);
  const timer = useRef<ReturnType<typeof setTimeout>>();
  const load = useCallback(async (force = false) => {
    if (document.hidden) return;
    clearTimeout(timer.current);
    const token = ++request.current;
    let delay = 120_000;
    if (force) setRefreshing(true);
    try {
      const result = await api.getModelAvailability(agent, force);
      if (token === request.current) {
        setAvailability(result);
        setError("");
        if (result.refreshing) delay = 3_000;
        else if (result.checked_at != null) {
          // Anchor the next check to the shared sample, not the time the
          // user opened this page or the time a slow CLI started probing.
          const remaining = result.checked_at * 1000 + delay - Date.now();
          if (remaining > 0) delay = Math.min(remaining, delay);
        }
      }
    } catch (e) {
      if (token === request.current) setError(String(e));
    } finally {
      if (token === request.current) {
        setRefreshing(false);
        if (!document.hidden) timer.current = setTimeout(() => void load(), delay);
      }
    }
  }, [agent]);

  useEffect(() => {
    let active = true;
    const visible = () => {
      clearTimeout(timer.current);
      if (document.hidden) return;
      void load();
    };
    const stop = listen<AgentTool>("model-availability-changed", ({payload}) => {
      if (active && payload === agent) void load();
    }).catch(() => undefined);
    document.addEventListener("visibilitychange", visible);
    visible();
    return () => {
      active = false;
      ++request.current;
      void stop.then(off => off?.());
      clearTimeout(timer.current);
      document.removeEventListener("visibilitychange", visible);
    };
  }, [load]);
  return { availability, refreshing: refreshing || availability?.refreshing, error, load };
}

export function ModelAvailabilityTool({ agent }: { agent: AgentTool }) {
  const { availability, refreshing, error, load } = useModelAvailability(agent);
  const [open, setOpen] = useState(false);
  const name = AGENT_TOOL_LABELS[agent];
  if (!availability) return error
    ? <Notice role="alert">{error} <button className="btn ghost small" onClick={() => void load()}>重试</button></Notice>
    : <DetailLoading>正在读取模型状态…</DetailLoading>;
  const { choices, quotas, note, checked_at: checked } = availability;
  const first = choices.find(choice => choice.state !== "unavailable");
  const summary = first ?? choices[0];
  const label = first && [first.provider, first.model || "工具默认模型"].filter(Boolean).join(" / ");
  const refresh = <button type="button" className="btn ghost small icon-button"
    aria-label={`刷新 ${name} 模型可用性`} disabled={refreshing}
    title={`刷新模型可用性 · ${checkedTime(checked)}`} onClick={() => void load(true)}>
    <Icon name="refresh" className={refreshing ? "spinning" : ""} />
  </button>;
  const timestamp = checked != null && <span className="muted small">{checkedTime(checked)} 更新</span>;
  const details = <div className="agent-model-breakdown">
    {choices.map(choice => <div key={JSON.stringify([choice.provider, choice.model])}>
      <div className="agent-model-line">
        <span>{choice.model || "工具默认模型"}{choice.provider && <span className="muted"> · {choice.provider}</span>}</span>
        <span className={statusClass(choice.state)}>{statusLabels[choice.state]}</span>
      </div>
      {choice.reason && <div className="muted small">{choice.reason}</div>}
    </div>)}
    {quotas.map((q, index) => <div className="agent-quota" key={index}>
      <div className="agent-model-line small">
        <span title={q.model ?? undefined}>{q.group} · {q.window}</span>
        <span className="muted">{quotaRemaining(q)}{q.reset_at != null && ` · 重置 ${checkedTime(q.reset_at)}`}</span>
      </div>
      {q.remaining_percent != null && <progress max="100" value={q.remaining_percent}
        aria-label={`${q.group} ${q.window} 剩余比例`} />}
    </div>)}
    {timestamp}
    {note && <span className="muted small">{note}</span>}
    {error && <Notice role="alert">{error}</Notice>}
  </div>;
  return <div className="agent-model-summary" role="group" aria-label={`${name} 模型可用性`}>
    <div className="agent-model-line">
      <button className="agent-model-toggle board-card-open" aria-haspopup="dialog"
        aria-label={`${name} · 模型可用性与额度`} title={`${label || name} · 查看可用性与额度`} onClick={() => setOpen(true)}>
        <Icon name="chart" />
        <span className="truncate">{label || "暂无可尝试模型"}</span>
        {first && choices.length > 1 && <span className="muted small">+{choices.length - 1}</span>}
      </button>
      {summary && <span className={statusClass(summary.state)} title={summary.reason ??
        (summary.state === "unknown" ? "状态未知，仍可尝试" : undefined)}>{statusLabels[summary.state]}</span>}
      {!open && refresh}
    </div>
    {summary?.reason && <span className="muted small">{summary.reason}</span>}
    {quotas.slice(0, 2).map((q, index) => {
      const title = [q.group, q.window, quotaRemaining(q), q.reset_at && `重置 ${checkedTime(q.reset_at)}`].filter(Boolean).join(" · ");
      return <div className="agent-quota-inline small" key={index} title={title}>
        <span className="truncate">{q.group === name ? q.window : `${q.group} · ${q.window}`}</span>
        {q.remaining_percent != null && <progress max="100" value={q.remaining_percent} aria-label={`${q.group} ${q.window} 剩余比例`} />}
        <span>{quotaRemaining(q)}</span>
      </div>;
    })}
    {quotas.length > 2 && <button className="link small" onClick={() => setOpen(true)}>全部 {quotas.length} 项额度</button>}
    {note && note !== summary?.reason && <span className="muted small agent-model-note">{note}</span>}
    <div className="agent-model-line">{timestamp}{!availability.enabled && <span className="muted small">未参与自动派工</span>}</div>
    {!open && error && <Notice role="alert">{error}</Notice>}
    {open && createPortal(<Modal title={`${name} · 模型可用性与额度`} actions={refresh} onClose={() => setOpen(false)}>
      {details}
    </Modal>, document.body)}
  </div>;
}
