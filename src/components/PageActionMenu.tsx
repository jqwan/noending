import { useRef, useState, type ReactNode } from "react";
import Icon from "./Icon";
import PopupMenu from "./PopupMenu";

/** 低频操作放在页头菜单内。确认框与执行状态由调用方持有，收起菜单不打断操作。 */
export default function PageActionMenu({ children, busy }: { children: ReactNode; busy?: boolean }) {
  const trigger = useRef<HTMLButtonElement>(null);
  const [open, setOpen] = useState(false);
  return <>
    <button type="button" className="btn ghost icon-button" ref={trigger} title="更多操作" aria-label="更多操作"
      aria-haspopup="menu" aria-expanded={open} aria-busy={busy} onClick={() => setOpen(!open)}>
      <Icon name="more" />
    </button>
    {open && <PopupMenu anchorRef={trigger} aria-label="更多操作" onDismiss={() => setOpen(false)}
      onClick={event => {
        // 等菜单项的点击处理完再卸载 Portal，捕获阶段关闭会吞掉原生点击。
        if (!(event.target as Element).closest("button:not(:disabled)")) return;
        trigger.current?.focus({ preventScroll: true });
        setOpen(false);
      }}>
      {children}
    </PopupMenu>}
  </>;
}
