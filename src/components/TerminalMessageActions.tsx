import { useId, useRef, useState } from "react";
import type { TerminalMessageDelivery } from "../types";
import Icon from "./Icon";
import PopupMenu from "./PopupMenu";
import TerminalMessageDeliveryButton from "./TerminalMessageDeliveryButton";

interface Props {
  delivery: TerminalMessageDelivery;
  onDeliveryChange: (value: TerminalMessageDelivery) => void;
  disableMode: boolean;
  hideMode?: boolean;
  disableSend: boolean;
  desktop?: boolean;
  manualInput?: boolean;
  expanded?: boolean;
  onExpand?: () => void;
}

export default function TerminalMessageActions({
  delivery, onDeliveryChange, disableMode, disableSend, desktop, manualInput, hideMode, expanded, onExpand,
}: Props) {
  const [showHelp, setShowHelp] = useState(false);
  const helpId = useId();
  const anchor = useRef<HTMLButtonElement>(null);
  const expandLabel = expanded ? "收起输入框" : "展开输入框";
  const help = <>
    {desktop && <p>Enter 发送，Shift+Enter 换行。{!manualInput && "可粘贴图片或文件路径。"}</p>}
    {expanded !== undefined && !manualInput && <p>输入 / 选择技能或指令模板。拖入文件或文件夹可添加路径，发送时由运行工具按权限访问。</p>}
    {manualInput && <p>终端里已有草稿时，先发送或移走草稿。若打开了命令列表，按 Esc 返回输入框。</p>}
  </>;
  return <>
    <div className="terminal-message-actions">
      {expanded !== undefined && <button type="button" className="btn ghost icon-button" aria-label={expandLabel}
        title={expandLabel} aria-expanded={expanded} onClick={onExpand}>
        <Icon name={expanded ? "minimize" : "maximize"} />
      </button>}
      {!hideMode && <TerminalMessageDeliveryButton value={delivery} onChange={onDeliveryChange} disabled={disableMode} />}
      <button type="button" ref={anchor} className="btn ghost icon-button" aria-label="输入提示" title="输入提示"
        aria-expanded={showHelp} aria-haspopup={expanded === undefined ? undefined : "dialog"}
        aria-controls={showHelp || expanded === undefined ? helpId : undefined}
        onClick={() => setShowHelp(open => !open)}>
        <Icon name="info" />
      </button>
      <button type="submit" className="btn primary icon-button terminal-message-submit" aria-label="发送" disabled={disableSend}
        aria-keyshortcuts={desktop ? "Enter" : undefined} title={desktop ? "发送（Enter），Shift+Enter 换行" : "发送"}>
        <Icon name="arrowUp" />
      </button>
    </div>
    {expanded === undefined
      ? <div id={helpId} className="terminal-message-help small muted" hidden={!showHelp}>{help}</div>
      : showHelp && <PopupMenu anchorRef={anchor} id={helpId} role="dialog" aria-label="输入提示"
        className="chat-input-help small muted" onDismiss={() => setShowHelp(false)}>{help}</PopupMenu>}
  </>;
}
