import type { MailFilter } from "./mailboxOrigin";
import "./mailboxFilters.css";

const tabs = [
  ["all", "全部"], ["unread", "未读"], ["ordinary", "普通"], ["task", "任务"], ["system", "系统"],
] as const;

export default function MailboxFilters({ value, onChange, unread }: {
  unread?: number; value: MailFilter; onChange: (filter: MailFilter) => void;
}) {
  return <div className="mailbox-filters" role="group" aria-label="筛选来信">
    {tabs.map(([id, label]) => <button type="button" key={id} aria-label={label} aria-pressed={value === id}
      onClick={() => { if (id !== value) onChange(id); }}>{label}{id === "unread" && !!unread && <span> {unread}</span>}</button>)}
  </div>;
}
