import { sessionFilesProjectId, useSessionFiles } from "./useSessionFiles";
import SessionSchedules from "../schedules/SessionSchedules";
import { capsOf } from "./sessionFormats";
import SummaryDelegationStatus from "./SummaryDelegationStatus";
import SummaryExtractionActions from "./SummaryExtractionActions";
import SessionDetailPanel from "./SessionDetailPanel";
import { DetailLayout, DetailPanelProvider } from "../../components/DetailLayout";
import { DetailContent, DetailSection } from "../../components/DetailSection";
import Notice from "../../components/Notice";
import { MailboxHistory } from "./MailboxMessages";
import { removedTargets } from "../../app/removedTargets";
import SummaryContent, { summaryMarkdown, SummaryControls, useSummaryExpansion } from "./SummaryContent";
import Icon from "../../components/Icon";
import { useCallback, useEffect, useRef, useState } from "react";
import "./sessions.css";
import { api } from "../../api";

import PageHeader from "../../layout/PageHeader";
import AgentToolIcon from "../../components/AgentToolIcon";
import { copyToClipboard, useRefreshSignal } from "../../components/common";
import { showToast } from "../../components/Toast";
import SessionSubpageTabs from "./SessionSubpageTabs";
import SessionHeaderActions from "./SessionHeaderActions";
import SessionSearchButton from "./SessionSearchButton";
import PermanentDeleteModal from "./PermanentDeleteModal";
import { sessionDisplayTitle } from "./SessionTable";
import {
  type AgentTool,
  type SessionContextView,
  type SessionDetail,
} from "../../types";
import type { Route } from "../../app/routes";

/**
 * Session Detail：一个逻辑会话（用户可感知、可 Resume 的主会话）的四块内容——
 * Conversation（只有 user/assistant prose）、Execution Info、Source / Lifecycle、Context。
 * 唯一的会话→会话链接是 fork 来源。
 */
import { sessionDetailCache, sessionContextCache } from "./sessionDetailCache";
import { useLoadingDelay } from "../../hooks/useLoadingDelay";
export { sessionDetailCache, sessionContextCache };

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
  const fileContext = useSessionFiles(sessionId, sessionFilesProjectId(detail), detail?.session.cwd);
  const [failed, setFailed] = useState(false);
  const showSkeleton = useLoadingDelay(!detail && !failed);
  /** Current summary content is generated from session history. */
  const [sessionCtx, setSessionCtx] = useState<SessionContextView | null>(() => sessionContextCache.get(sessionId) ?? null);
  const summaryExpansion = useSummaryExpansion(sessionCtx?.fields?.summary);
  const [ctxReadError, setCtxReadError] = useState(false);
  const refreshRequest = useRef(0);
  const currentSessionId = useRef(sessionId);
  // 已归档动作（Session Lifecycle & Deletion）：执行中的 busy、
  // 以及从详情页直接发起的删除 Modal。归档的确认与执行在
  // SessionHeaderActions（三个子页共用）。
  const [archiveBusy, setArchiveBusy] = useState(false);
  const [purgeOpen, setPurgeOpen] = useState(false);

  useEffect(() => {
    setCtxReadError(false);
    if (currentSessionId.current !== sessionId) {
      currentSessionId.current = sessionId;
      setDetail(sessionDetailCache.get(sessionId) ?? null);
      setSessionCtx(sessionContextCache.get(sessionId) ?? null);
    }
  }, [sessionId]);

  /** 打开 / 刷新这一页：详情与 Session Context 都是纯读取。 */
  const refresh = useCallback(() => {
    // 委托回执与同步都能触发刷新，旧请求不得覆盖刚保存的摘要。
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
    api.getSessionContext(sessionId)
      .then((c) => {
        if (!isCurrent()) return;
        sessionContextCache.set(sessionId, c);
        setSessionCtx(c);
        setCtxReadError(false);
      })
      .catch(() => { if (isCurrent()) setCtxReadError(true); });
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
        <PageHeader title={fallbackDisplayTitle} icon={fallbackAgent ? <AgentToolIcon agent={fallbackAgent} size={18} /> : <Icon name="chat" />} navigation={<SessionSubpageTabs sessionId={sessionId} title={fallbackDisplayTitle} agent={fallbackAgent} navigate={navigate} />}>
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

  /** 复制当前摘要：保留 Markdown 原文。 */
  const copyContext = async () => {
    if (!sessionCtx?.fields) return;
    const ok = await copyToClipboard(summaryMarkdown(sessionCtx.fields.summary));
    showToast(ok ? "已复制会话摘要" : "复制失败");
  };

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
  const hasMessages = detail.ingested_message_sequence > 0;

  return (
    <DetailPanelProvider kind="session" fileContext={fileContext}><div className="main session-detail detail-page">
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
            <SessionSearchButton key={sessionId} sessionId={sessionId} navigate={navigate} />
            <SessionHeaderActions key={`actions:${sessionId}`}
              sessionId={sessionId}
              agent={session.agent}
              sourceKind={session.source_kind}
              title={title}
              archived={archived}
              cwdExists={workspacePath ? workspacePath.exists : (detail.session.cwd ? detail.can_resume : true)}
              onChanged={refresh}
              onPurge={() => setPurgeOpen(true)}
              onRestore={doRestore}
            />
          </>
        )}
      />

      {/* 右栏承载只读事实（运行工具、条数、会话信息），左栏是内容本身（摘要）。 */}
      <DetailLayout panel={<SessionDetailPanel key={sessionId} detail={detail} navigate={navigate} />}><MailboxHistory sessionId={sessionId} navigate={navigate} />
{!archived && capsOf(session.agent, session.source_kind).terminal && <SessionSchedules key={sessionId} sessionId={sessionId} />}
<DetailSection sectionId="summary" label="会话摘要" title={<>
                <Icon name="spark" />
                <span>会话摘要{sessionCtx?.fields?.summary ? `（${sessionCtx?.fields?.summary.items.length}）` : ""}</span>
              </>} actions={<>
                <SummaryControls expansion={summaryExpansion} />
                {sessionCtx?.fields?.summary && (
                  <button
                    type="button"
                    className="btn ghost icon-button small"
                    title="复制摘要"
                    aria-label="复制摘要"
                    onClick={copyContext}
                  >
                    <Icon name="copy" />
                  </button>
                )}
                {hasMessages && sessionCtx && (
                  <SummaryExtractionActions key={sessionId} id={sessionId} pending={sessionCtx.pending}
                    targetProject={workspacePath?.project_id ?? session.project_id} archived={archived} />
                )}
              </>} status={<>
                <SummaryDelegationStatus key={sessionId} id={sessionId} onCompleted={refresh} />
                {sessionCtx?.pending && <div className="small muted">有新消息待并入摘要。</div>}
                {ctxReadError && <Notice>读取会话摘要失败。
                  <button type="button" className="btn small ghost" onClick={refresh}>重试读取摘要</button>
                </Notice>}
              </>}>
            {sessionCtx && sessionCtx.fields ? (
              <DetailContent label="会话摘要内容" className="md-body">
                <SummaryContent expansion={summaryExpansion}>
                  {sessionCtx.fields?.summary ?? {items:[]}}
                </SummaryContent>
              </DetailContent>
            ) : ctxReadError ? null : sessionCtx === null ? (
              <div className="skeleton" style={{ height: 48, borderRadius: "var(--radius-md)" }} />
            ) : (
              <div className="detail-empty">
                {!hasMessages ? "暂无消息" : "暂无摘要"}
              </div>
            )}
          </DetailSection>
      </DetailLayout>

      {/* 危险操作：删除只在正常状态下出现；已归档的动作在顶部横幅。
          归档的确认弹窗在 SessionHeaderActions 里。 */}
      {purgeOpen && (
        <PermanentDeleteModal
          sessionId={sessionId}
          onClose={() => { setPurgeOpen(false); refresh(); }}
          onDeleted={() => {
            sessionDetailCache.delete(sessionId);
            sessionContextCache.delete(sessionId);
            setPurgeOpen(false);
            navigate({ view: "sessions", scope: "archived" });
          }}
        />
      )}

    </div></DetailPanelProvider>
  );
}
