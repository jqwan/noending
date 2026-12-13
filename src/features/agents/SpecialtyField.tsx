import { useId } from "react";

const limit = 80;

export function validSpecialty(value: string) {
  return Array.from(value.trim()).length <= limit && !/[\p{Cc}\p{Zl}\p{Zp}]/u.test(value);
}

export default function SpecialtyField({ value, disabled, onChange }: {
  value: string;
  disabled: boolean;
  onChange: (value: string) => void;
}) {
  const id = useId();
  return <div className="dialog-field">
    <div className="agent-card-form-row">
      <label className="label bold" htmlFor={id}>职业专长</label>
      <span className="muted small" id={`${id}-length`}>{Array.from(value.trim()).length} / {limit} 字</span>
    </div>
    <input id={id} className="input" type="text" value={value} disabled={disabled} data-dialog-autofocus
      placeholder="如交互设计、用户研究" aria-invalid={!validSpecialty(value)}
      aria-describedby={`${id}-length`} onChange={event => onChange(event.target.value)} />
  </div>;
}
