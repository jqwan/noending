import PageActionMenu from "../../components/PageActionMenu";
import { PopupMenuItem } from "../../components/PopupMenu";
import DialogActions from "../../components/DialogActions";
import { useOperationState, refreshOperationStatus } from "../../hooks/useOperationState";
import { useEffect, useState, type ReactNode } from "react";
import type { Route } from "../../app/routes";
import WorkstreamFormModal from "../workstreams/WorkstreamFormModal";
import { api } from "../../api";
import { Modal } from "../../components/common";
import { showToast } from "../../components/Toast";
import Icon from "../../components/Icon";
import { capsOf } from "./sessionFormats";
import { desktopContinueState, useDesktopOpen, useExternalResume, useToolStatus } from "./continueDesktop";
import type { AgentTool, AgentToolStatusEntry } from "../../types";
import { useSessionRename } from "./SessionRename";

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

type SessionMenuProps = {
  sessionId: string; agent: AgentTool; sourceKind?: string; archived: boolean; cwdExists?: boolean;
  projectId?: string | null; live?: boolean; navigate?: (route: Route) => void;
  title?: string;
  customTitle?: string | null;
};

export function SessionActionMenu({ session, busy, children }: {
  session?: SessionMenuProps; busy: boolean; children: ReactNode;
}) {
  const [creatingFor, setCreatingFor] = useState<string>();
  const rename = useSessionRename(session?.sessionId, session?.title, session?.customTitle);
  useEffect(() => { setCreatingFor(undefined); }, [session?.sessionId]);
  const external = useExternalResume(session?.sessionId ?? "");
  const unavailable = session?.archived ? "已归档的会话不能继续，请先取消归档"
    : session?.live ? "请先关闭运行中的内嵌终端"
    : session?.cwdExists === false ? "工作目录不存在，无法继续会话" : undefined;
  return <>
    <PageActionMenu busy={busy || external.busy}>
      {rename.actions}
      {session && capsOf(session.agent, session.sourceKind).terminal &&
        <PopupMenuItem role="menuitem" title={unavailable} aria-busy={external.busy}
          disabled={busy || external.busy || !!unavailable} onClick={() => void external.resume()}>
          <Icon name="terminal" />在外部终端中继续
        </PopupMenuItem>}
      {session?.navigate && !session.archived &&
        <PopupMenuItem role="menuitem" disabled={busy} onClick={() => setCreatingFor(session.sessionId)}>
          <Icon name="tasks" />新建任务
        </PopupMenuItem>}
      {children}
    </PageActionMenu>
    {rename.dialog}
    {session && creatingFor === session.sessionId && <WorkstreamFormModal initialProjectId={session.projectId ?? undefined}
      onClose={() => setCreatingFor(undefined)} onCreated={task => session.navigate?.({
        view: "workstream", workstreamId: task.id, initialTitle: task.title,
      })} />}
  </>;
}

/** Record/detail actions. Terminal navigation lives in the shared titlebar switcher. */
export default function SessionHeaderActions(props: SessionMenuProps & {
  title: string; onChanged: () => void; onPurge?: () => void; onRestore?: () => void;
}) {
  const { sessionId, agent, sourceKind, title, archived, cwdExists, onChanged, onPurge, onRestore } = props;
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
    <SessionActionMenu session={props} busy={archiveBusy}>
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
    </SessionActionMenu>
    {confirmArchive && (
      <Modal title="归档" onClose={() => { if (!archiveBusy) setConfirmArchive(false); }}>
        <p style={{ margin: "0 0 10px", maxWidth: "72ch" }}>
          <b>{title}</b> 会移至「已归档」，归档后不能通过 NoEnding 继续。仍可同步和搜索历史消息。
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
