import PageActionMenu from "../../components/PageActionMenu";
import { PopupMenuItem } from "../../components/PopupMenu";
import DialogActions from "../../components/DialogActions";
import { useOperationState, refreshOperationStatus } from "../../hooks/useOperationState";
import { useState } from "react";
import { api } from "../../api";
import { Modal } from "../../components/common";
import { showToast } from "../../components/Toast";
import Icon from "../../components/Icon";
import { capsOf } from "./sessionFormats";
import { desktopContinueState, useDesktopOpen, useToolStatus } from "./continueDesktop";
import type { AgentTool, AgentToolStatusEntry } from "../../types";

export function DesktopContinueButton({ sessionId, agent, sourceKind, archived, cwdExists, toolStatus, menu, className = "btn ghost icon-button", label = "在桌面应用中继续" }: {
  sessionId: string; agent: AgentTool; sourceKind?: string; archived: boolean; cwdExists?: boolean;
  toolStatus?: Record<string, AgentToolStatusEntry> | null; menu?: boolean; className?: string; label?: string;
}) {
  const localStatus = useToolStatus(toolStatus === undefined);
  const status = toolStatus === undefined ? localStatus : toolStatus;
  const { busy, open } = useDesktopOpen(agent);
  if (!capsOf(agent, sourceKind).desktop) return null;
  const availability = desktopContinueState({ agent, source_kind: sourceKind, archived_at: archived ? "archived" : null, cwd_exists: cwdExists }, status?.[agent]);
  return <button type="button" className={menu ? "popup-menu-item" : className} role={menu ? "menuitem" : undefined} aria-label={label} aria-busy={busy} title={busy ? "正在打开桌面应用…" : availability.title}
    disabled={busy || availability.disabled} onClick={(e) => {
      if (!menu) e.stopPropagation();
      void open(sessionId);
    }}><Icon name="desktop" />{menu && label}</button>;
}

/** Record/detail actions. Terminal navigation lives in the shared titlebar switcher. */
export default function SessionHeaderActions({ sessionId, agent, sourceKind, title, archived, cwdExists, onChanged, onPurge, onRestore }: {
  sessionId: string; agent: AgentTool; sourceKind: string | undefined; title: string;
  archived: boolean; cwdExists?: boolean; onChanged: () => void;
  onPurge?: () => void; onRestore?: () => void;
}) {
  const [confirmArchive, setConfirmArchive] = useState(false);
  const [archiveBusy, setArchiveBusy] = useState(false);
  const toolStatus = useToolStatus(capsOf(agent, sourceKind).desktop);
  const sync = useOperationState("sync", "session", sessionId);
  const [syncing, setSyncing] = useState(false);
  const syncStatus = sync.queued ? "排队同步中…" : syncing || sync.busy ? "同步中…" : null;
  const handleSync = async () => {
    if (syncing || sync.busy || sync.checking) return;
    setSyncing(true);
    try { await api.refreshSession(sessionId); showToast("正在同步最新对话…"); onChanged(); }
    catch (e) { showToast(`同步失败：${String(e)}`); }
    finally { await refreshOperationStatus(true); setSyncing(false); }
  };
  const doArchive = async () => {
    setArchiveBusy(true);
    try { await api.archiveSession(sessionId); showToast("已归档"); setConfirmArchive(false); onChanged(); }
    catch (e) { showToast(`归档失败：${String(e)}`); }
    finally { setArchiveBusy(false); }
  };
  const handleRestore = async () => {
    if (archiveBusy) return;
    if (onRestore) {
      onRestore();
      return;
    }
    setArchiveBusy(true);
    try {
      await api.restoreSession(sessionId);
      showToast("已恢复");
      onChanged();
    } catch (e) {
      showToast(`恢复失败：${String(e)}`);
    } finally {
      setArchiveBusy(false);
    }
  };
  return <>
    <PageActionMenu busy={archiveBusy}>
      <DesktopContinueButton menu toolStatus={toolStatus} sessionId={sessionId} agent={agent} sourceKind={sourceKind} archived={archived} cwdExists={cwdExists} />
      <PopupMenuItem role="menuitem" aria-label="增量同步" title={sync.error ? "无法读取同步状态" : syncStatus ?? "同步最新对话"}
        disabled={syncing || sync.busy || sync.checking} onClick={() => void handleSync()}>
        <Icon name="refresh" className={syncStatus ? "spinning" : ""} />{syncStatus ?? "增量同步"}
      </PopupMenuItem>
      <div className="popup-menu-divider" />
      {!archived ? (
        <PopupMenuItem role="menuitem" disabled={archiveBusy} onClick={() => setConfirmArchive(true)}><Icon name="archive" />归档</PopupMenuItem>
      ) : <>
        <PopupMenuItem role="menuitem" disabled={archiveBusy} onClick={() => void handleRestore()}><Icon name="unarchive" />取消归档</PopupMenuItem>
        {onPurge && <PopupMenuItem role="menuitem" className="danger" disabled={archiveBusy} onClick={onPurge}><Icon name="trash" />永久删除</PopupMenuItem>}
      </>}
    </PageActionMenu>
    {confirmArchive && (
      <Modal title="归档" onClose={() => { if (!archiveBusy) setConfirmArchive(false); }}>
        <p style={{ margin: "0 0 10px", maxWidth: "72ch" }}>
          <b>{title}</b> 会移至「已归档」，归档后不能通过 NoEnding 继续。消息同步、搜索和摘要更新保持可用。
        </p>
        <p className="small muted">运行工具 原始会话会保留。</p>
        <DialogActions>
          <button className="btn" onClick={() => setConfirmArchive(false)} disabled={archiveBusy}>取消</button>
          <button className="btn primary" onClick={doArchive} disabled={archiveBusy}>
            {archiveBusy ? "处理中…" : "归档"}
          </button>
        </DialogActions>
      </Modal>
    )}
  </>;
}
