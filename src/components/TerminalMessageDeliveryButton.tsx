import Icon from "./Icon";
import type { TerminalMessageDelivery } from "../types";

export default function TerminalMessageDeliveryButton({ value, onChange, disabled }: {
  value: TerminalMessageDelivery;
  onChange: (value: TerminalMessageDelivery) => void;
  disabled?: boolean;
}) {
  const immediate = value === "steer";
  const current = immediate ? "立即插队" : "排队发送";
  const next = immediate ? "排队发送" : "立即插队";
  return <button type="button" className={`btn ghost icon-button terminal-delivery-toggle${immediate ? " on" : ""}`}
    aria-label={`发送模式：${current}`} aria-pressed={immediate} title={`当前：${current}；点击切换为${next}`}
    disabled={disabled} onClick={() => onChange(immediate ? "queue" : "steer")}>
    <Icon name={immediate ? "bolt" : "clock"} />
  </button>;
}
