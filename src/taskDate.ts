// A calendar date has no time zone. An instant is displayed in the viewer's zone.
export function taskDate(value: string) {
  if (/^\d{4}-\d{2}-\d{2}$/.test(value)) return value;
  const date = new Date(value);
  if (Number.isNaN(date.valueOf())) return value;
  const pair = (n: number) => String(n).padStart(2, "0");
  return `${date.getFullYear()}-${pair(date.getMonth() + 1)}-${pair(date.getDate())} ${pair(date.getHours())}:${pair(date.getMinutes())}`;
}
