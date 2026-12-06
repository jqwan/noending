import type { ReactNode } from "react";
import Icon from "./Icon";

export function SearchField({ label, placeholder, value, onChange, disabled, dialogAutoFocus }: {
  label: string; placeholder: string; value: string; onChange: (value: string) => void; disabled?: boolean; dialogAutoFocus?: boolean;
}) {
  return <label className="board-search">
    <Icon name="search" />
    <input type="text" className="ws-search" aria-label={label} placeholder={placeholder}
      value={value} disabled={disabled} data-dialog-autofocus={dialogAutoFocus || undefined} onChange={event => onChange(event.target.value)} />
  </label>;
}

/** 看板共用的搜索与筛选卡片；筛选内容和读取状态由页面维护。 */
export default function BoardToolbar({ searchLabel, placeholder, query, onQueryChange, children, className = "" }: {
  searchLabel: string;
  placeholder: string;
  query: string;
  onQueryChange: (value: string) => void;
  children: ReactNode;
  className?: string;
}) {
  return <section className={`ui-section board-toolbar ${className}`} aria-label={`${searchLabel}与筛选`}>
    <SearchField label={searchLabel} placeholder={placeholder} value={query} onChange={onQueryChange} />
    {children}
  </section>;
}
