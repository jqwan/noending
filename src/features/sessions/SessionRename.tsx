import { useRef, useState, type KeyboardEvent, type MouseEvent } from "react";
import { api } from "../../api";
import { notifyDataChanged } from "../../app/routes";
import { Modal } from "../../components/common";
import DialogActions from "../../components/DialogActions";
import Icon from "../../components/Icon";
import PopupMenu, { PopupMenuItem } from "../../components/PopupMenu";
import { showToast } from "../../components/Toast";
import { sessionDetailCache } from "./sessionDetailCache";
import { clearSessionsCache } from "./sessionsCache";

export const SESSION_RENAMED = "noending:session-renamed";

/** Keep the dialog outside the menu so closing the menu does not unmount it. */
export function useSessionRename(sessionId?: string | null, title?: string | null, customTitle?: string | null) {
  const [editing, setEditing] = useState<string | null>(null);
  const [value, setValue] = useState("");
  const [busy, setBusy] = useState(false);
  const save = async (id: string, next: string | null) => {
    if (busy) return;
    setBusy(true);
    try {
      await api.renameSession(id, next);
      sessionDetailCache.delete(id);
      clearSessionsCache();
      window.dispatchEvent(new CustomEvent(SESSION_RENAMED, { detail: { id, title: next } }));
      notifyDataChanged(["sessions"]);
      setEditing(null);
      showToast(next === null ? "已恢复默认名称" : "已重命名");
    } catch (error) {
      showToast(`修改名称失败：${String(error)}`);
    } finally { setBusy(false); }
  };
  const actions = sessionId && <>
    <PopupMenuItem role="menuitem" disabled={busy} onClick={() => { setValue(customTitle ?? title ?? ""); setEditing(sessionId); }}>
      <Icon name="edit" />重命名
    </PopupMenuItem>
    {customTitle && <PopupMenuItem role="menuitem" disabled={busy} onClick={() => void save(sessionId, null)}>
      <Icon name="refresh" />恢复默认名称
    </PopupMenuItem>}
  </>;
  const trimmed = value.trim();
  const tooLong = [...trimmed].length > 80;
  const dialog = editing && <Modal title="重命名会话" closeDisabled={busy} onClose={() => setEditing(null)}>
    <form className="ui-form" onSubmit={event => {
      event.preventDefault();
      if (trimmed && !tooLong) void save(editing, trimmed);
    }}>
      <label className="dialog-field">会话名称
        <input type="text" className="input" data-dialog-autofocus value={value} disabled={busy}
          onFocus={event => event.currentTarget.select()}
          onChange={event => setValue(event.target.value)} />
      </label>
      {tooLong && <span role="alert" className="small">会话名称最多 80 个字符</span>}
      <DialogActions>
        <button type="button" className="btn" disabled={busy} onClick={() => setEditing(null)}>取消</button>
        <button className="btn primary" type="submit" disabled={busy || !trimmed || tooLong}>保存</button>
      </DialogActions>
    </form>
  </Modal>;
  return { actions, dialog };
}

export function useSessionContextMenu(id: string, title: string | null, customTitle?: string | null) {
  const anchor = useRef<HTMLElement | null>(null);
  const [open, setOpen] = useState(false);
  const rename = useSessionRename(id, title, customTitle);
  const onContextMenu = (event: MouseEvent<HTMLElement>) => {
    event.preventDefault();
    event.stopPropagation();
    setOpen(true);
  };
  const onContextKey = (event: KeyboardEvent<HTMLElement>) => {
    if (event.key !== "ContextMenu" && !(event.shiftKey && event.key === "F10")) return;
    event.preventDefault();
    event.stopPropagation();
    setOpen(true);
  };
  const menu = <>
    {open && <PopupMenu anchorRef={anchor} aria-label="会话操作" onDismiss={() => setOpen(false)}
      onClick={event => { if ((event.target as Element).closest("button")) { setOpen(false); anchor.current?.focus(); } }}>
      {rename.actions}
    </PopupMenu>}
    {rename.dialog}
  </>;
  return { anchor, onContextMenu, onContextKey, menu };
}
