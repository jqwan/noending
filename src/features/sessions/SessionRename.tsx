import { useRef, useState, type KeyboardEvent, type MouseEvent } from "react";
import { api } from "../../api";
import { notifyDataChanged } from "../../app/routes";
import { Modal } from "../../components/common";
import DialogActions from "../../components/DialogActions";
import Icon from "../../components/Icon";
import Notice from "../../components/Notice";
import PopupMenu, { PopupMenuItem } from "../../components/PopupMenu";
import { showToast } from "../../components/Toast";
import { sessionDetailCache } from "./sessionDetailCache";
import { clearSessionsCache } from "./sessionsCache";

function RenameDialog({ id, title, close }: { id: string; title?: string | null; close: () => void }) {
  const [value, setValue] = useState(title ?? "");
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const trimmed = value.trim();
  const tooLong = [...trimmed].length > 80;
  const save = async () => {
    if (busy || !trimmed || tooLong) return;
    setBusy(true);
    setError("");
    try {
      await api.renameSession(id, trimmed);
      sessionDetailCache.delete(id);
      clearSessionsCache();
      notifyDataChanged(["sessions"]);
      close();
      showToast("已重命名");
    } catch (failure) {
      setError(`会话重命名失败：${failure instanceof Error ? failure.message : String(failure)}`);
    } finally { setBusy(false); }
  };
  return <Modal title="重命名会话" closeDisabled={busy} onClose={close}>
    <form className="ui-form" onSubmit={event => { event.preventDefault(); void save(); }}>
      <label className="dialog-field">会话名称
        <input type="text" className="input" data-dialog-autofocus value={value} disabled={busy}
          onFocus={event => event.currentTarget.select()}
          onChange={event => { setValue(event.target.value); setError(""); }} />
      </label>
      {tooLong && <span role="alert" className="small">会话名称最多 80 个字符</span>}
      {error && <Notice>{error}</Notice>}
      <DialogActions>
        <button type="button" className="btn" disabled={busy} onClick={close}>取消</button>
        <button className="btn primary" type="submit" disabled={busy || !trimmed || tooLong}>保存</button>
      </DialogActions>
    </form>
  </Modal>;
}

/** 弹窗独立于菜单，终端切换会话或失去改名能力时撤下旧入口。 */
export function useSessionRename(sessionId: string | null | undefined, title: string | null | undefined, canRename?: boolean) {
  const [editing, setEditing] = useState<string | null>(null);
  const id = canRename === true ? sessionId : null;
  if (editing && editing !== id) setEditing(null);
  const actions = id && <PopupMenuItem role="menuitem" onClick={() => setEditing(id)}>
    <Icon name="edit" />重命名
  </PopupMenuItem>;
  const dialog = editing && editing === id && <RenameDialog id={editing} title={title}
    close={() => setEditing(current => current === editing ? null : current)} />;
  return { actions, dialog };
}

export function useSessionContextMenu(id: string, title: string | null, canRename?: boolean) {
  const anchor = useRef<HTMLElement | null>(null);
  const [open, setOpen] = useState(false);
  const rename = useSessionRename(id, title, canRename);
  if (open && !rename.actions) setOpen(false);
  const onContextMenu = (event: MouseEvent<HTMLElement> | KeyboardEvent<HTMLElement>) => {
    if (!rename.actions) return;
    event.preventDefault();
    event.stopPropagation();
    setOpen(true);
  };
  const onContextKey = (event: KeyboardEvent<HTMLElement>) => {
    if (event.key === "ContextMenu" || (event.shiftKey && event.key === "F10")) onContextMenu(event);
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
