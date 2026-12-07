import { useId } from "react";
import CustomSelect from "../../components/CustomSelect";
import { monthOrdinals, repeatUnits, repeatWeekdays, type RepeatRule } from "./repeatRule";

const monthModes = [
  { value: "day", label: "按日期" },
  { value: "weekday", label: "按星期" },
] as const;

const monthDays = [
  ...Array.from({ length: 31 }, (_, index) => ({ value: String(index + 1), label: `${index + 1} 日` })),
  { value: "-1", label: "最后一天" },
];

const endOptions = [
  { value: "never", label: "不设结束" },
  { value: "until", label: "到指定日期" },
  { value: "count", label: "重复指定次数" },
] as const;

export function WeekdayPicker({ selected, disabled, onChange }: {
  selected: string[];
  disabled: boolean;
  onChange: (days: string[]) => void;
}) {
  return <div className="dialog-field">
    <span className="label bold">重复日</span>
    <div className="toolbar schedule-weekdays" role="group" aria-label="重复日">
      {repeatWeekdays.map(({ value, label }) => (
        <button key={value} className="btn small" type="button" aria-pressed={selected.includes(value)}
          disabled={disabled} onClick={() => onChange(selected.includes(value)
            ? selected.filter(day => day !== value)
            : repeatWeekdays.filter(day => day.value === value || selected.includes(day.value)).map(day => day.value))}>
          {label}
        </button>
      ))}
    </div>
    {!selected.length && <span className="warning small">请至少选择一天。</span>}
  </div>;
}

export default function CustomRepeatFields({ rule, start, disabled, onChange }: {
  rule: RepeatRule;
  start: string;
  disabled: boolean;
  onChange: (patch: Partial<RepeatRule>) => void;
}) {
  const id = useId();
  return <>
    <div className="dialog-form-columns">
      <div className="dialog-field">
        <label className="label bold" htmlFor={`${id}-interval`}>重复间隔</label>
        <div className="schedule-repeat-interval">
          <input className="input" type="number" id={`${id}-interval`} min={1} max={65535} step={1}
            required disabled={disabled} value={rule.interval} onChange={e => onChange({ interval: e.target.value })} />
          <CustomSelect ariaLabel="间隔单位" value={rule.unit} options={[...repeatUnits]} disabled={disabled}
            onChange={value => onChange({ unit: value as RepeatRule["unit"] })} />
        </div>
      </div>
      <div className="dialog-field">
        <label className="label bold" htmlFor={`${id}-time`}>触发时间</label>
        <input className="input" type="time" id={`${id}-time`} required disabled={disabled}
          value={rule.time} onChange={e => onChange({ time: e.target.value })} />
      </div>
    </div>
    {rule.unit === "WEEKLY" && <WeekdayPicker selected={rule.weekdays} disabled={disabled}
      onChange={weekdays => onChange({ weekdays })} />}
    {rule.unit === "MONTHLY" && <>
      <div className="dialog-form-columns">
        <div className="dialog-field">
          <span className="label bold">每月规则</span>
          <CustomSelect ariaLabel="每月规则" value={rule.monthMode} options={[...monthModes]} disabled={disabled}
            onChange={value => onChange({ monthMode: value as RepeatRule["monthMode"] })} />
        </div>
        {rule.monthMode === "day" ? <div className="dialog-field">
          <span className="label bold">日期</span>
          <CustomSelect ariaLabel="日期" value={rule.monthDay} options={monthDays} disabled={disabled}
            onChange={monthDay => onChange({ monthDay })} />
        </div> : <div className="dialog-field">
          <span className="label bold">星期</span>
          <div className="schedule-repeat-interval">
            <CustomSelect ariaLabel="第几个星期" value={rule.ordinal} options={[...monthOrdinals]} disabled={disabled}
              onChange={ordinal => onChange({ ordinal })} />
            <CustomSelect ariaLabel="星期几" value={rule.monthWeekday} options={[...repeatWeekdays]} disabled={disabled}
              onChange={monthWeekday => onChange({ monthWeekday })} />
          </div>
        </div>}
      </div>
      {rule.monthMode === "day" && Number(rule.monthDay) >= 29 &&
        <p className="muted small schedule-repeat-note">没有这一天的月份会跳过。</p>}
    </>}
    {rule.unit === "YEARLY" && <p className="muted small schedule-repeat-note">按开始日期的月日重复。</p>}
    <div className="dialog-form-columns">
      <div className="dialog-field">
        <span className="label bold">结束条件</span>
        <CustomSelect ariaLabel="结束条件" value={rule.end} options={[...endOptions]} disabled={disabled}
          onChange={value => onChange({ end: value as RepeatRule["end"] })} />
      </div>
      {rule.end === "count" && <div className="dialog-field">
        <label className="label bold" htmlFor={`${id}-count`}>重复次数</label>
        <input className="input" type="number" id={`${id}-count`} min={1} max={4294967295} step={1}
          required disabled={disabled} value={rule.count} onChange={e => onChange({ count: e.target.value })} />
      </div>}
      {rule.end === "until" && <div className="dialog-field">
        <label className="label bold" htmlFor={`${id}-until`}>结束日期（含当天）</label>
        <input className="input" type="date" id={`${id}-until`} min={start.slice(0, 10)} required disabled={disabled}
          value={rule.until} onChange={e => onChange({ until: e.target.value })} />
      </div>}
    </div>
  </>;
}
