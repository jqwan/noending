import { useSessionTerminals } from "./useSessionTerminals";
import { sessionFilesProjectId, useSessionFiles } from "./useSessionFiles";
import SessionSchedules from "../schedules/SessionSchedules";
import { capsOf } from "./sessionFormats";
import { SplitButton, useConversationPane } from "../../app/conversationPanes";
import SessionDetailPanel from "./SessionDetailPanel";
import SessionTaskWorkPanel from "./SessionTaskWorkPanel";
import { DetailLayout, DetailPanelProvider } from "../../components/DetailLayout";
import { MailboxHistory } from "./MailboxMessages";
import { removedTargets } from "../../app/removedTargets";
import Icon from "../../components/Icon";
import { useCallback, useEffect, useRef, useState } from "react";
import "./sessions.css";
import { api } from "../../api";

import PageHeader from "../../layout/PageHeader";
import AgentToolIcon from "../../components/AgentToolIcon";
import { useRefreshSignal } from "../../components/common";
import { showToast } from "../../components/Toast";
import SessionSubpageTabs from "./SessionSubpageTabs";
import SessionHeaderActions from "./SessionHeaderActions";
import SessionSearchButton from "./SessionSearchButton";
import PermanentDeleteModal from "./PermanentDeleteModal";
import { sessionDisplayTitle } from "./SessionTable";
import type { AgentTool, SessionDetail } from "../../types";
import type { Route } from "../../app/routes";

import { sessionDetailCache } from "./sessionDetailCache";
import { useLoadingDelay } from "../../hooks/useLoadingDelay";
export { sessionDetailCache };

export default function SessionDetailView({
  sessionId,
  initialTitle,
  initialTool,
  navigate,
}: {
  sessionId: string;
  initialTitle?: string;
  initialTool?: AgentTool;
  navigate: (r: Route) => void;
}) {
  const [detail, setDetail] = useState<SessionDetail | null>(() => sessionDetailCache.get(sessionId) ?? null);
  const { terminals } = useSessionTerminals();
  const pane = useConversationPane();
  const fileContext = useSessionFiles(sessionId, sessionFilesProjectId(detail), detail?.session.cwd);
  const [failed, setFailed] = useState(false);
  const showSkeleton = useLoadingDelay(!detail && !failed);
  const refreshRequest = useRef(0);
  // 已归档动作（Session Lifecycle & Deletion）：执行中的 busy、
  // 以及从详情页直接发起的删除 Modal。归档的确认与执行在
  // SessionHeaderActions（三个子页共用）。
  const [archiveBusy, setArchiveBusy] = useState(false);
  const [purgeOpen, setPurgeOpen] = useState(false);

  useEffect(() => {
    setDetail(sessionDetailCache.get(sessionId) ?? null);
    setFailed(false);
  }, [sessionId]);

  const refresh = useCallback(() => {
    const request = ++refreshRequest.current;
    const isCurrent = () => request === refreshRequest.current && !removedTargets.sessions.has(sessionId);
    api.getSessionDetail(sessionId)
      .then((d) => {
        if (!isCurrent()) return;
        sessionDetailCache.set(sessionId, d);
        setDetail(d);
        setFailed(false);
      })
      .catch((e) => { if (isCurrent()) { console.error(e); setFailed(true); } });
  }, [sessionId]);
  useEffect(refresh, [refresh]);
  useRefreshSignal(refresh);

  const fallbackAgent = initialTool;
  const fallbackRawTitle = initialTitle;
  const fallbackDisplayTitle = fallbackRawTitle ? sessionDisplayTitle(fallbackRawTitle) : "";

  /**
   * 没拿到数据时也要把 PageHeader 画出来：标题行吸在应用标题栏那条 band 上，
   * 加载态若不渲染它，整条标题栏会先消失再补回来，比"内容区里一行加载中"显眼得多。
   */

  if (!detail) {
    return (
      <div className="main session-detail" role="status">
        <PageHeader title={fallbackDisplayTitle} actions={<SplitButton />} icon={fallbackAgent ? <AgentToolIcon agent={fallbackAgent} size={18} /> : <Icon name="chat" />} navigation={<SessionSubpageTabs sessionId={sessionId} title={fallbackDisplayTitle} agent={fallbackAgent} navigate={navigate} />}>
          {failed && (
            <>
              <p className="muted small">
                这个 Session 可能已经被 AgentTool 自己清理。本地数据没有被修改，可以重试。
              </p>
              <div className="invite">
                <button className="btn small" onClick={refresh}>重试</button>
              </div>
            </>
          )}
        </PageHeader>
        {!failed && showSkeleton && (
          <div style={{ display: "flex", flexDirection: "column", gap: 16, marginTop: 16 }}>
            <div className="skeleton" style={{ height: 120, borderRadius: "var(--radius-lg)" }} />
            <div className="skeleton" style={{ height: 180, borderRadius: "var(--radius-lg)" }} />
          </div>
        )}
      </div>
    );
  }
  const { session } = detail;

  const title = sessionDisplayTitle(session.title);
  /** 单一生命周期权威：null = 正常，时间戳 = 在已归档。 */
  const archived = session.archived_at !== null;

  /** 从已归档恢复：archived_at 清空后本页就地回到正常形态。 */
  const doRestore = async () => {
    if (archiveBusy) return;
    setArchiveBusy(true);
    try {
      await api.restoreSession(sessionId);
      showToast("已恢复");
      refresh();
    } catch (e) {
      console.error(e);
      showToast(String(e));
    } finally {
      setArchiveBusy(false);
    }
  };
  /** 派生链自带的路径与 Project。 */
  const workspacePath = detail.workspace_path;

  return (
    <DetailPanelProvider sessionId={sessionId} kind="session" forceDrawer={pane.split} fileContext={fileContext}><div className="main session-detail detail-page">
      <PageHeader
        title={title} icon={<AgentToolIcon agent={session.agent} size={18} />}
        navigation={<SessionSubpageTabs
              sessionId={sessionId}
              title={title}
              entry={undefined}
              agent={session.agent}
              sourceKind={session.source_kind}
              archived={archived}
              navigate={navigate}
            />}
        actions={(
          <>
            <SplitButton />
            <SessionSearchButton key={sessionId} sessionId={sessionId} navigate={navigate} />
            <SessionHeaderActions key={`actions:${sessionId}`}
              sessionId={sessionId} projectId={sessionFilesProjectId(detail)} navigate={navigate}
              live={terminals.some(t => t.live && t.session_id === sessionId)}
              agent={session.agent}
              sourceKind={session.source_kind}
              title={title}
              canRename={detail.session.id === sessionId && detail.can_rename}
              archived={archived}
              cwdExists={workspacePath ? workspacePath.exists : (detail.session.cwd ? detail.can_resume : true)}
              onChanged={refresh}
              onPurge={() => setPurgeOpen(true)}
              onRestore={doRestore}
            />
          </>
        )}
      />

      <DetailLayout panel={<>
        <SessionDetailPanel key={sessionId} detail={detail} navigate={navigate} />
        <SessionTaskWorkPanel key={`work:${sessionId}`} sessionId={sessionId} navigate={navigate} />
      </>}>
        <MailboxHistory sessionId={sessionId} navigate={navigate} readOnly={archived} />
        {!archived && capsOf(session.agent, session.source_kind).terminal && (
          <SessionSchedules key={sessionId} sessionId={sessionId} />
        )}
      </DetailLayout>

      {purgeOpen && (
        <PermanentDeleteModal
          sessionId={sessionId}
          onClose={() => { setPurgeOpen(false); refresh(); }}
          onDeleted={() => {
            sessionDetailCache.delete(sessionId);
            setPurgeOpen(false);
            navigate({ view: "sessions", scope: "archived" });
          }}
        />
      )}

    </div></DetailPanelProvider>
  );
}
