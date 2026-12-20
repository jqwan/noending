import "./schedules.css";
import { useEffect, useId, useState, type ReactNode } from "react";
import CustomSelect from "../../components/CustomSelect";
import DialogActions from "../../components/DialogActions";
import Notice from "../../components/Notice";
import Icon, { type IconName } from "../../components/Icon";
import type { HeartbeatScheduleDefinition, ScheduleDefinition, ScheduleFrequency, SessionSchedule } from "../../types";

import { api } from "../../api";
import CustomRepeatFields, { WeekdayPicker } from "./CustomRepeatFields";
import { createRepeatRule, decodeRepeatRule, encodeRepeatRule, formatLocalDateTime, repeatRuleLabel, repeatWeekdays } from "./repeatRule";

export const frequencyOptions = [
  { value: "once", label: "单次触发" },
  { value: "interval", label: "固定间隔" },
  { value: "daily", label: "每天" },
  { value: "weekly", label: "每周" },
  { value: "custom", label: "自定义重复" },
];
export function frequencyLabel(frequency: ScheduleFrequency | null) {
  if (!frequency) return "手动触发";
  if (frequency.kind === "custom") return repeatRuleLabel(frequency.rule, frequency.start);
  if (frequency.kind === "once") return "单次 · " + new Date(frequency.at * 1000).toLocaleString();
  if (frequency.kind === "interval") return `每 ${frequency.minutes} 分钟`;
  const when = frequency.kind === "weekly" ? frequency.weekdays.map(d => repeatWeekdays[d - 1]?.label).join("、") : "每天";
  return `${when} ${frequency.time}`;
}

export function ScheduleTiming({ schedule }: { schedule: SessionSchedule<{ frequency: ScheduleFrequency | null }> }) {
  const { definition, finished, next_at, last_at, last_result } = schedule;
  const waiting = last_result?.startsWith("等待投递") === true;
  if (waiting && next_at !== null && last_at !== null && next_at <= last_at) {
    return <>{frequencyLabel(definition.frequency)}<br />{last_result}</>;
  }
  const status = finished ? "已结束" : next_at === null ? "已暂停" : `下次 ${new Date(next_at * 1000).toLocaleString()}`;
  return <>
    {frequencyLabel(definition.frequency)}{definition.frequency && <> · {status}</>}
    {!waiting && last_at && <><br />上次 {new Date(last_at * 1000).toLocaleString()} · {last_result}</>}
  </>;
}

export function IconAction({
  label,
  icon,
  disabled,
  onClick,
}: {
  label: string;
  icon: IconName;
  disabled?: boolean;
  onClick: () => void;
}) {
  return (
    <button
      type="button"
      className="btn ghost icon-button small"
      title={label}
      aria-label={label}
      disabled={disabled}
      onClick={onClick}
    >
      <Icon name={icon} />
    </button>
  );
}

export function ConfirmAction({
  busy,
  onCancel,
  onConfirm,
  label,
  danger,
  children,
}: {
  busy: boolean;
  onCancel: () => void;
  onConfirm: () => void;
  label: string;
  danger?: boolean;
  children: ReactNode;
}) {
  return (
    <>
      <p className="dialog-confirm-copy">{children}</p>
      <DialogActions>
        <button type="button" className="btn" disabled={busy} onClick={onCancel}>
          取消
        </button>
        <button type="button" className={danger ? "btn danger" : "btn primary"} disabled={busy} onClick={onConfirm}>
          {busy ? "处理中…" : label}
        </button>
      </DialogActions>
    </>
  );
}

type ScheduleFormProps = {
  saveLabel?: string;
  activeSchedule?: boolean;
  leadingFields?: ReactNode;
  submitDisabled?: boolean;
  busy: boolean;
  onCancel: () => void;
  children?: ReactNode;
} & (
  | { kind?: "prompt"; initial?: ScheduleDefinition; onSave: (value: ScheduleDefinition) => void }
  | { kind: "heartbeat"; initial?: HeartbeatScheduleDefinition; onSave: (value: HeartbeatScheduleDefinition) => void }
);

export function ScheduleForm(props: ScheduleFormProps) {
  const { initial, activeSchedule, busy, onCancel, children, leadingFields, submitDisabled, saveLabel = "保存" } = props;
  const heartbeat = props.kind === "heartbeat";
  const prompt = props.kind === "heartbeat" ? undefined : props.initial;
  const id = useId();
  const [name, setName] = useState(prompt?.name ?? "");
  const [description, setDescription] = useState(prompt?.description ?? "");
  const initialFrequency = initial?.frequency;
  const [scheduled, setScheduled] = useState(heartbeat || !!initialFrequency);
  const [kind, setKind] = useState<ScheduleFrequency["kind"]>(initialFrequency?.kind ?? "interval");
  const [minutes, setMinutes] = useState(
    String(initialFrequency?.kind === "interval" ? initialFrequency.minutes : 30),
  );
  const [time, setTime] = useState(
    initialFrequency && "time" in initialFrequency ? initialFrequency.time : "09:00",
  );
  const initialCustom = initialFrequency?.kind === "custom" ? initialFrequency : undefined;
  const initialStart = initialFrequency?.kind === "once" ? initialFrequency.at : initialCustom?.start;
  const [start, setStart] = useState(() => formatLocalDateTime(initialStart ?? Math.floor(Date.now() / 60000) * 60 + 60));
  // Keep the saved instant when a rule's anchor lands in a repeated local hour.
  const sameStart = initialStart !== undefined && start === formatLocalDateTime(initialStart);
  const startAt = sameStart ? initialStart : Date.parse(start) / 1000;
  const [initialRepeat] = useState(() => initialCustom && decodeRepeatRule(initialCustom.rule, start));
  const [repeat, setRepeat] = useState(() => initialRepeat ?? createRepeatRule(start));
  const [advanced, setAdvanced] = useState(Boolean(initialCustom && !initialRepeat));
  const [rawRule, setRawRule] = useState(initialCustom?.rule ?? "");
  const visualRule = encodeRepeatRule(repeat);
  // Rewriting an equivalent rule would reset the stored next execution time.
  const keptRule = initialCustom && initialRepeat && sameStart && visualRule === encodeRepeatRule(initialRepeat)
    ? initialCustom.rule : visualRule;
  const rule = advanced ? (rawRule === initialCustom?.rule ? rawRule : rawRule.trim()) : keptRule;
  const decodedRawRule = advanced ? decodeRepeatRule(rawRule, start) : undefined;
  const [preview, setPreview] = useState<{ key: string; text: string; valid: boolean }>();
  const previewKey = JSON.stringify([rule, startAt]);
  const previewReady = preview?.key === previewKey;
  const hasRule = Boolean(rule.trim());
  const hasStart = Number.isFinite(startAt);
  useEffect(() => {
    if (!scheduled || kind !== "custom" || !hasRule || !hasStart) return;
    let active = true;
    const timer = window.setTimeout(() => {
      api
        .previewSchedule({ kind: "custom", rule, start: startAt })
        .then((at) => {
          if (active)
            setPreview({
              key: previewKey,
              valid: at !== null || activeSchedule === false,
              text:
                at === null ? "规则没有将来的触发时间。" : "下次触发 · " + new Date(at * 1000).toLocaleString(),
            });
        })
        .catch((e) => {
          if (active) setPreview({ key: previewKey, text: String(e), valid: false });
        });
    }, 250);
    return () => {
      active = false;
      window.clearTimeout(timer);
    };
  }, [scheduled, kind, rule, startAt, previewKey, hasRule, hasStart, activeSchedule]);
  const [weekdays, setWeekdays] = useState(initialFrequency?.kind === "weekly" ? initialFrequency.weekdays : [1]);
  const frequency: ScheduleFrequency =
    kind === "custom"
      ? { kind, rule, start: startAt }
      : kind === "once"
        ? { kind, at: startAt }
        : kind === "interval"
          ? { kind, minutes: Number(minutes) }
          : kind === "weekly"
            ? { kind, time, weekdays }
            : { kind, time };
  const pastOnce = frequency.kind === "once" && hasStart && activeSchedule
    && frequency.at * 1000 <= Date.now();
  const validTiming =
    (kind !== "custom" || (hasRule && hasStart && previewReady && preview.valid)) &&
    (frequency.kind !== "once" || (hasStart && !pastOnce)) &&
    (frequency.kind !== "interval" || (Number.isInteger(frequency.minutes) && frequency.minutes >= 1 && frequency.minutes <= 4294967295)) &&
    (!("time" in frequency) || !!frequency.time) &&
    (kind !== "weekly" || weekdays.length > 0);
  const valid = (!scheduled || validTiming) && (heartbeat || (name.trim() && description.trim()));
  return (
    <form
      onSubmit={(e) => {
        e.preventDefault();
        if (!valid || busy || submitDisabled) return;
        if (props.kind === "heartbeat") props.onSave({ kind: "heartbeat", frequency });
        else props.onSave({ name: name.trim(), description, frequency: scheduled ? frequency : null });
      }}
    >
      <div className="ui-form">
        {leadingFields}
        {!heartbeat && <>
          <div className="dialog-field">
            <label className="label bold" htmlFor={id}>
              名称
            </label>
            <input
              id={id}
              type="text"
              className="input"
              data-dialog-autofocus
              required
              disabled={busy}
              value={name}
              onChange={(e) => setName(e.target.value)}
            />
          </div>
          <div className="dialog-field">
            <label className="label bold" htmlFor={id + "-prompt"}>
              提示词
            </label>
            <textarea
              id={id + "-prompt"}
              className="input textarea"
              rows={4}
              placeholder="输入触发时发送给会话的内容"
              required
              disabled={busy}
              value={description}
              onChange={(e) => setDescription(e.target.value)}
            />
          </div>
        </>}
        {!heartbeat && <label className="schedule-timing-toggle">
          <input type="checkbox" checked={scheduled} disabled={busy} onChange={event => setScheduled(event.target.checked)} />
          定时触发
        </label>}
        {scheduled && <fieldset className="dialog-form-group inset-card compact ui-form" aria-label={heartbeat ? undefined : "定时触发"}>
          {heartbeat && <legend className="label bold">触发设置</legend>}
          <div className="dialog-form-columns">
            <div className="dialog-field">
              <div className="schedule-frequency-label">
                <span className="label bold">重复频率</span>
                {kind === "custom" && <button type="button" className="link small" disabled={busy}
                  onClick={() => {
                    if (advanced) setRepeat(decodedRawRule ?? createRepeatRule(start));
                    else if (rule) setRawRule(rule);
                    setAdvanced(!advanced);
                  }}>
                  {advanced ? (decodedRawRule ? "使用图形设置" : "用图形设置替换规则") : "编辑高级规则"}
                </button>}
              </div>
              <CustomSelect
                ariaLabel="重复频率"
                value={kind}
                options={frequencyOptions}
                disabled={busy}
                onChange={(v) => setKind(v as typeof kind)}
              />
            </div>
            {kind === "once" || kind === "custom" ? (
              <div className="dialog-field">
                <label className="label bold" htmlFor={id + "-start"}>
                  开始时间（本地时间）
                </label>
                <input
                  className="input"
                  id={id + "-start"}
                  type="datetime-local"
                  required
                  disabled={busy}
                  value={start}
                  onChange={(e) => setStart(e.target.value)}
                />
              </div>
            ) : kind === "interval" ? (
              <div className="dialog-field">
                <label className="label bold" htmlFor={id + "-minutes"}>
                  间隔（分钟）
                </label>
                <input
                  className="input"
                  id={id + "-minutes"}
                  type="number"
                  min={1}
                  max={4294967295}
                  step={1}
                  required
                  disabled={busy}
                  value={minutes}
                  onChange={(e) => setMinutes(e.target.value)}
                />
              </div>
            ) : (
              <div className="dialog-field">
                <label className="label bold" htmlFor={id + "-time"}>
                  本地时间
                </label>
                <input
                  className="input"
                  id={id + "-time"}
                  type="time"
                  required
                  disabled={busy}
                  value={time}
                  onChange={(e) => setTime(e.target.value)}
                />
              </div>
            )}
          </div>
          {pastOnce && <Notice tone="warning">请选择将来的开始时间。</Notice>}
          {kind === "custom" && <>
            {advanced ? <div className="dialog-field">
              <label className="label bold" htmlFor={id + "-rule"}>
                重复规则（RRULE）
              </label>
              <input
                type="text"
                className="input mono"
                id={id + "-rule"}
                required
                disabled={busy}
                value={rawRule}
                onChange={(e) => setRawRule(e.target.value)}
              />
            </div> : <CustomRepeatFields rule={repeat} start={start} disabled={busy}
              onChange={patch => setRepeat(current => ({ ...current, ...patch }))} />}
            {hasRule && hasStart && (previewReady
              ? <Notice tone={preview.valid ? "info" : "error"} role={preview.valid ? "status" : undefined}>{preview.text}</Notice>
              : <span className="muted small" role="status">正在验证规则…</span>)}
          </>}
          {kind === "weekly" && <WeekdayPicker disabled={busy}
            selected={repeatWeekdays.filter((_, index) => weekdays.includes(index + 1)).map(day => day.value)}
            onChange={selected => setWeekdays(repeatWeekdays.flatMap((day, index) => selected.includes(day.value) ? [index + 1] : []))} />}
        </fieldset>}
        {children}
      </div>
      <DialogActions>
        <button type="button" className="btn" disabled={busy} onClick={onCancel}>
          取消
        </button>
        <button type="submit" className="btn primary" disabled={busy || !valid || submitDisabled}>
          {busy ? "保存中…" : saveLabel}
        </button>
      </DialogActions>
    </form>
  );
}
