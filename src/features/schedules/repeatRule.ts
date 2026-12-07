export const repeatUnits = [
  { value: "DAILY", label: "天" },
  { value: "WEEKLY", label: "周" },
  { value: "MONTHLY", label: "月" },
  { value: "YEARLY", label: "年" },
] as const;

export const repeatWeekdays = [
  { value: "MO", label: "周一" }, { value: "TU", label: "周二" }, { value: "WE", label: "周三" },
  { value: "TH", label: "周四" }, { value: "FR", label: "周五" }, { value: "SA", label: "周六" },
  { value: "SU", label: "周日" },
] as const;

export const monthOrdinals = [
  { value: "1", label: "第一个" }, { value: "2", label: "第二个" }, { value: "3", label: "第三个" },
  { value: "4", label: "第四个" }, { value: "5", label: "第五个" }, { value: "-1", label: "最后一个" },
] as const;

const units = new Set<string>(repeatUnits.map(({ value }) => value));
const weekdayCodes = repeatWeekdays.map(({ value }) => value);
type RepeatUnit = typeof repeatUnits[number]["value"];

export type RepeatRule = {
  unit: RepeatUnit;
  interval: string;
  time: string;
  weekdays: string[];
  monthMode: "day" | "weekday";
  monthDay: string;
  ordinal: string;
  monthWeekday: string;
  end: "never" | "until" | "count";
  until: string;
  count: string;
};

export function formatLocalDateTime(timestamp: number) {
  const date = new Date(timestamp * 1000);
  return new Date(date.getTime() - date.getTimezoneOffset() * 60000).toISOString().slice(0, 16);
}

export function createRepeatRule(start: string): RepeatRule {
  const date = new Date(start);
  const weekday = weekdayCodes[(date.getDay() + 6) % 7] ?? "MO";
  return {
    unit: "MONTHLY", interval: "1", time: "09:00", weekdays: [weekday],
    monthMode: "day", monthDay: "1", ordinal: "1", monthWeekday: weekday,
    end: "never", until: start.slice(0, 10), count: "10",
  };
}

function boundedInteger(value: string, min: number, max: number) {
  return /^\d+$/.test(value) && Number(value) >= min && Number(value) <= max;
}

function endOfDay(day: string) {
  const date = new Date(`${day}T23:59:59`);
  if (!Number.isFinite(date.getTime())) return null;
  return date.toISOString().replace(/[-:]|\.\d{3}/g, "");
}

export function encodeRepeatRule(rule: RepeatRule) {
  if (!boundedInteger(rule.interval, 1, 65535) || !/^([01]\d|2[0-3]):[0-5]\d$/.test(rule.time)) return "";
  const [hour, minute] = rule.time.split(":").map(Number);
  const fields = [`FREQ=${rule.unit}`, `INTERVAL=${Number(rule.interval)}`];
  if (rule.unit === "WEEKLY") {
    const selected = weekdayCodes.filter(day => rule.weekdays.includes(day));
    if (!selected.length) return "";
    fields.push(`BYDAY=${selected.join(",")}`);
  }
  if (rule.unit === "MONTHLY") {
    fields.push(rule.monthMode === "day" ? `BYMONTHDAY=${rule.monthDay}` : `BYDAY=${rule.ordinal}${rule.monthWeekday}`);
  }
  fields.push(`BYHOUR=${hour}`, `BYMINUTE=${minute}`);
  if (rule.end === "count") {
    if (!boundedInteger(rule.count, 1, 4294967295)) return "";
    fields.push(`COUNT=${Number(rule.count)}`);
  }
  if (rule.end === "until") {
    const until = endOfDay(rule.until);
    if (!until) return "";
    fields.push(`UNTIL=${until}`);
  }
  return fields.join(";");
}

/** Only project rules whose full meaning fits the form. Other rules stay in the text editor. */
export function decodeRepeatRule(raw: string, start: string): RepeatRule | undefined {
  const anchor = new Date(start);
  if (!Number.isFinite(anchor.getTime())) return undefined;
  const fields = new Map<string, string>();
  for (const field of raw.trim().toUpperCase().replace(/^RRULE:/, "").split(";")) {
    const pair = /^([A-Z]+)=([^=]+)$/.exec(field);
    if (!pair || fields.has(pair[1])) return undefined;
    fields.set(pair[1], pair[2]);
  }
  const take = (key: string) => {
    const value = fields.get(key);
    fields.delete(key);
    return value;
  };
  const unit = take("FREQ");
  const interval = take("INTERVAL") ?? "1";
  const hour = take("BYHOUR") ?? String(anchor.getHours());
  const minute = take("BYMINUTE") ?? String(anchor.getMinutes());
  if (!unit || !units.has(unit) || !boundedInteger(interval, 1, 65535)
    || !boundedInteger(hour, 0, 23) || !boundedInteger(minute, 0, 59)) return undefined;

  const rule = createRepeatRule(start);
  rule.unit = unit as RepeatUnit;
  rule.interval = String(Number(interval));
  rule.time = [hour, minute].map(part => String(Number(part)).padStart(2, "0")).join(":");
  if (unit === "WEEKLY") {
    const selected = take("BYDAY")?.split(",") ?? rule.weekdays;
    rule.weekdays = weekdayCodes.filter(day => selected.includes(day));
    if (rule.weekdays.length !== selected.length) return undefined;
  }
  if (unit === "MONTHLY") {
    const day = take("BYMONTHDAY");
    const weekday = take("BYDAY");
    if (day && weekday) return undefined;
    if (weekday) {
      const match = /^(-1|[1-5])(MO|TU|WE|TH|FR|SA|SU)$/.exec(weekday);
      if (!match) return undefined;
      rule.monthMode = "weekday";
      rule.ordinal = match[1];
      rule.monthWeekday = match[2];
    } else {
      rule.monthDay = day ?? String(anchor.getDate());
      if (rule.monthDay !== "-1" && !boundedInteger(rule.monthDay, 1, 31)) return undefined;
      rule.monthDay = String(Number(rule.monthDay));
    }
  }
  const count = take("COUNT");
  const until = take("UNTIL");
  if (fields.size || (count && until)) return undefined;
  if (count) {
    if (!boundedInteger(count, 1, 4294967295)) return undefined;
    rule.end = "count";
    rule.count = String(Number(count));
  }
  if (until) {
    const utc = /^(\d{4})(\d{2})(\d{2})T(\d{2})(\d{2})(\d{2})Z$/.exec(until);
    if (!utc) return undefined;
    const instant = Date.parse(`${utc[1]}-${utc[2]}-${utc[3]}T${utc[4]}:${utc[5]}:${utc[6]}Z`);
    if (!Number.isFinite(instant)) return undefined;
    rule.until = formatLocalDateTime(instant / 1000).slice(0, 10);
    if (endOfDay(rule.until) !== until) return undefined;
    rule.end = "until";
  }
  return rule;
}

export function repeatRuleLabel(raw: string, start: number) {
  const rule = decodeRepeatRule(raw, formatLocalDateTime(start));
  if (!rule) return "高级重复规则";
  const unit = repeatUnits.find(({ value }) => value === rule.unit)?.label;
  let when = `每 ${rule.interval} ${unit}`;
  if (rule.unit === "WEEKLY") {
    when += ` · ${repeatWeekdays.filter(day => rule.weekdays.includes(day.value)).map(day => day.label).join("、")}`;
  }
  if (rule.unit === "MONTHLY") {
    const monthDay = rule.monthDay === "-1" ? "最后一天" : `${rule.monthDay} 日`;
    const ordinal = monthOrdinals.find(({ value }) => value === rule.ordinal)?.label;
    const weekday = repeatWeekdays.find(({ value }) => value === rule.monthWeekday)?.label;
    when += ` · ${rule.monthMode === "day" ? monthDay : `${ordinal}${weekday}`}`;
  }
  if (rule.unit === "YEARLY") when += ` · ${new Date(start * 1000).toLocaleDateString(undefined, { month: "long", day: "numeric" })}`;
  if (rule.end === "count") return `${when} ${rule.time} · 共 ${rule.count} 次`;
  if (rule.end === "until") return `${when} ${rule.time} · 至 ${rule.until}`;
  return `${when} ${rule.time}`;
}
