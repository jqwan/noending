import { useId, useState } from "react";
import type { TerminalMessageDelivery } from "../types";
import Icon from "./Icon";
import TerminalMessageDeliveryButton from "./TerminalMessageDeliveryButton";

interface Props {
  delivery: TerminalMessageDelivery;
  onDeliveryChange: (value: TerminalMessageDelivery) => void;
  disableMode: boolean;
  hideMode?: boolean;
  disableSend: boolean;
  desktop?: boolean;
  manualInput?: boolean;
}

export default function TerminalMessageActions({
  delivery, onDeliveryChange, disableMode, disableSend, desktop, manualInput, hideMode,
}: Props) {
  const [showHelp, setShowHelp] = useState(false);
  const helpId = useId();
  return <>
    <div className="terminal-message-actions">
      {!hideMode && <TerminalMessageDeliveryButton value={delivery} onChange={onDeliveryChange} disabled={disableMode} />}
      <button type="button" className="btn ghost icon-button" aria-label="输入提示" title="输入提示"
        aria-expanded={showHelp} aria-controls={helpId} onClick={() => setShowHelp(open => !open)}>
        <Icon name="info" />
      </button>
      <button type="submit" className="btn primary icon-button terminal-message-submit" aria-label="发送" disabled={disableSend}
        aria-keyshortcuts={desktop ? "Enter" : undefined} title={desktop ? "发送（Enter），Shift+Enter 换行" : "发送"}>
        <Icon name="arrowUp" />
      </button>
    </div>
    <div id={helpId} className="terminal-message-help small muted" hidden={!showHelp}>
      {desktop && <p>Enter 发送，Shift+Enter 换行。{!manualInput && "可粘贴图片或文件路径。"}</p>}
      {manualInput && <p>终端里已有草稿时，先发送或移走草稿。若打开了命令列表，按 Esc 返回输入框。</p>}
    </div>
  </>;
}
