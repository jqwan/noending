import type { ReactNode } from "react";
import Icon, { type IconName } from "./Icon";

export default function DialogChoice({ name, ariaLabel, type = "checkbox", group, icon, checked, disabled, onChange, description, status }: {
  name: string;
  ariaLabel?: string;
  type?: "checkbox" | "radio";
  group?: string;
  icon: IconName;
  checked: boolean;
  disabled?: boolean;
  onChange: () => void;
  description?: ReactNode;
  status?: ReactNode;
}) {
  return <label className="dialog-choice" title={name}>
    <Icon name={icon} />
    <span className="dialog-choice-text">
      <span className="truncate">{name}</span>
      {description && <span className="muted small dialog-choice-description">{description}</span>}
    </span>
    {status}
    <input type={type} name={group} aria-label={ariaLabel ?? name} checked={checked} disabled={disabled} onChange={onChange} />
  </label>;
}
