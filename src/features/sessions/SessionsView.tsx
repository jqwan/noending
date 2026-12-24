import { useBoard, byName, byRecent } from "../../hooks/useBoard";
import { DeviceMark } from "../workspaces/linked";
import { matchesLinked, useBoardWorkspaces, useLinkedItems } from "../workspaces/LinkedItems";
import { liveFilter, useSessionTerminals } from "./useSessionTerminals";
import BoardLoading from "../../components/BoardLoading";
import BoardToolbar, { boardCount } from "../../components/BoardToolbar";
import DialogActions from "../../components/DialogActions";
import { useObjectMatches, ObjectSearchFeedback } from "../search/useObjectMatches";
import { EVT_REMOVED, removedTargets } from "../../app/removedTargets";
import { useViewScroll } from "../../hooks/useViewState";
import { useCallback, useEffect, useMemo, useState } from "react";
import "./sessions.css";
import { api } from "../../api";
import { capsOf } from "./sessionFormats";
import { continueSessionDesktopWithToast } from "./continueDesktop";

import PageHeader from "../../layout/PageHeader";
import EmptyState from "../../components/EmptyState";
import Icon from "../../components/Icon";
import { Modal, useRefreshSignal } from "../../components/common";
import { showToast } from "../../components/Toast";
import SessionCards, {
  sessionDisplayTitle,
} from "./SessionTable";
import PermanentDeleteModal from "./PermanentDeleteModal";
import { AGENT_TOOL_LABELS, type IngestSource, type Project, type SessionListItem } from "../../types";
import type { Route, SessionScope } from "../../app/routes";

/**
 * 会话列表用轻量数据筛选执行记录，详情与消息按需读取。
 * 未归档和已归档使用相同的筛选与展示，归档只改变继续和删除动作。
 */
import { sessionsCache, clearSessionsCache } from "./sessionsCache";
export { clearSessionsCache };

export default function SessionsView({ navigate, scope }: {
  navigate: (r: Route) => void;
  scope?: SessionScope;
}) {
  const statePrefix = "sessions";
  const [archivedMode, setArchivedMode] = useState(scope === "archived");
  const [sessions, setSessions] = useState<SessionListItem[] | null>(() => archivedMode ? sessionsCache.archivedSessions : sessionsCache.normalSessions);
  const [projects, setProjects] = useState<Project[]>(sessionsCache.projects);
  /** Session 来源只用来把"空"拆成两种真实情况：未登记来源 vs 尚未发现会话。
   *  读失败时保持 null，文案退回中性说法，不把"读不到"说成"没启用"。 */
  const [sources, setSources] = useState<IngestSource[] | null>(sessionsCache.sources);

  const [loadFailed, setLoadFailed] = useState(false);
  const [archiveSessionId, setArchiveSessionId] = useState<string | null>(null);
  const [archiveBusy, setArchiveBusy] = useState(false);
  const [unarchiveBusy, setUnarchiveBusy] = useState(false);
  const [bulkPurgeOpen, setBulkPurgeOpen] = useState(false);
  const [bulkPurgeBusy, setBulkPurgeBusy] = useState(false);
  /** 删除 Modal 的目标 Session（已归档行 / 恢复冲突提示都可能打开它）。 */
  const [purgeSessionId, setPurgeSessionId] = useState<string | null>(null);
  const refresh = useCallback(() => {
    setLoadFailed(false);
    let cancelled = false;
    // 来源列表独立加载：它只为普通模式的空状态分类服务，读失败不该让整张表
    // 变成"读取失败"；已归档模式压根用不到它，不发请求。
    if (!archivedMode) {
      api.listIngestSources()
        .then((ss) => {
          if (!cancelled) {
            setSources(ss);
            sessionsCache.sources = ss;
          }
        })
        .catch((e) => {
          console.error(e);
          if (!cancelled) {
            setSources(null);
            sessionsCache.sources = null;
          }
        });
    }
    // 两个归档范围共用项目筛选。
    const archivedList = () => api.listSessions(undefined, undefined, "archived");
    Promise.all([
      archivedMode ? archivedList() : api.listSessions(),
      api.listProjects(),
    ])
      .then(([ss, ps]) => {
        if (cancelled) return;
        ss = ss.filter(s => !removedTargets.sessions.has(s.id));
        ps = ps?.filter(p => !removedTargets.projects.has(p.id));
        setProjects(ps ?? []);
        sessionsCache.projects = ps ?? [];
        if (!archivedMode) sessionsCache.normalSessions = ss;
        else sessionsCache.archivedSessions = ss;
        setSessions(ss);
        setLoadFailed(false);
      })
      .catch((e) => {
        if (cancelled) return;
        console.error(e);
        setLoadFailed(true);
      });
    return () => { cancelled = true; };
  }, [archivedMode]);
  useEffect(() => {
    const remove = () => setSessions(rows => rows?.filter(s => !removedTargets.sessions.has(s.id)) ?? null);
    window.addEventListener(EVT_REMOVED, remove);
    return () => window.removeEventListener(EVT_REMOVED, remove);
  }, []);
  useEffect(refresh, [refresh]);
  useRefreshSignal(refresh);
  useEffect(() => {
    const isArchived = scope === "archived";
    setArchivedMode(isArchived);
    setSessions(isArchived ? sessionsCache.archivedSessions : sessionsCache.normalSessions);
  }, [scope]);

  const projectNameById = useMemo(
    () => new Map(projects.map((p) => [p.id, p.name])),
    [projects],
  );

  const board = useBoard(statePrefix, [byRecent, byName], archivedMode ? "archive" : "");
  const { query, viewMode, match } = board;
  const workspaces = useBoardWorkspaces(archivedMode);
  const { terminals, loading: loadingTerminals, failed: terminalError } = useSessionTerminals();
  const running = useMemo(() => new Set(terminals.filter(t => t.live).map(t => t.session_id)), [terminals]);
  // 与项目徽章一致，仅把存在物理锚点的会话算作项目成员。
  const candidates = useMemo(() => sessions?.filter(s => match("workspace", "local") && match("tool", s.agent)
    && match("project", (s.workspace_path_id && s.project_id) || "none")
    && match("live", loadingTerminals || terminalError ? "unknown" : running.has(s.id) ? "yes" : "no"))
    ?? null, [sessions, match, running, loadingTerminals, terminalError]);
  const candidateIds = useMemo(() => candidates?.map(item => item.id) ?? [], [candidates]);
  const search = useObjectMatches("session", query, sessions, candidateIds);
  const shown = useMemo(() => {
    if (!candidates || search.pending || search.error) return null;
    return candidates
      .filter((s) => !search.ids || search.ids.has(s.id));
  }, [candidates, search]);

  const directory = useLinkedItems("session");
  const linkedProjects = useLinkedItems("project");
  const linked = useMemo(() => archivedMode ? [] : directory.filter(item => match("workspace", item.route.origin)
    && match("tool", item.agent ?? "") && match("project", item.projectKey ?? "none")
    && match("live", item.remoteSession?.live ? "yes" : "no") && matchesLinked(item, query)), [archivedMode, directory, match, query]);
  const total = (sessions?.length ?? 0) + (archivedMode ? 0 : directory.length);

  const archiveTarget = sessions?.find((s) => s.id === archiveSessionId) ?? null;
  const archive = async () => {
    if (!archiveTarget || archiveBusy) return;
    setArchiveBusy(true);
    try {
      await api.archiveSession(archiveTarget.id);
      showToast("已归档");
      setArchiveSessionId(null);
      sessionsCache.normalSessions = null;
      sessionsCache.archivedSessions = null;
      refresh();
    } catch (e) {
      console.error(e);
      showToast(`归档失败：${String(e)}`);
    } finally {
      setArchiveBusy(false);
    }
  };

  /** 删除全部已归档会话；源仍存在的会话下次同步会重新入库。 */
  const bulkPurge = async () => {
    if (!archivedMode || !sessions || sessions.length === 0 || bulkPurgeBusy) return;
    const targets = [...sessions];
    let purged = 0;
    let failed = 0;
    setBulkPurgeBusy(true);
    for (const session of targets) {
      try {
        await api.permanentlyDeleteSession(session.id);
        purged += 1;
      } catch (e) {
        failed += 1;
        console.error(`删除会话失败：${session.id}`, e);
      }
    }
    setBulkPurgeBusy(false);
    setBulkPurgeOpen(false);
    sessionsCache.normalSessions = null;
    sessionsCache.archivedSessions = null;
    refresh();
    showToast(
      failed === 0
        ? `已删除 ${purged} 个会话`
        : `已删除 ${purged} 个会话，${failed} 个失败`,
    );
  };

  /** 恢复失败要把后端的拒绝原因原样给出。 */
  const unarchive = async (s: SessionListItem) => {
    if (unarchiveBusy || bulkPurgeBusy) return;
    setUnarchiveBusy(true);
    try {
      await api.restoreSession(s.id);
      showToast(`已恢复「${sessionDisplayTitle(s.title)}」`);
      sessionsCache.normalSessions = null;
      sessionsCache.archivedSessions = null;
      refresh();
    } catch (e) {
      console.error(e);
      showToast(String(e));
    } finally { setUnarchiveBusy(false); }
  };


  /** 来源读不到时保持中性提示；来源不存在时给出可定位的目录。 */
  const noSources = sources !== null && sources.length === 0;
  const missingSourcePath = sources?.find((source) => !source.exists)?.path ?? "";
  const emptyTitle = noSources ? "还没有会话来源" : "还没有发现本地会话";
  const emptyHint = noSources ? "请添加会话来源目录。" : missingSourcePath
    ? `来源目录不存在：${missingSourcePath}` : "新建会话，或检查会话来源。";

  const loadFailedState = (
    <EmptyState
      title={archivedMode ? "读取已归档失败。" : "读取会话失败。"}
      actions={<button className="btn small" onClick={refresh}>重试</button>}
    />
  );

  const scrollRef = useViewScroll(`${statePrefix}.scroll`, sessions !== null);

  return (
    <div className="main board-page">
      <PageHeader count={boardCount(shown ? shown.length + linked.length : undefined, total, board.active)}
        title="会话" icon={<Icon name="chat" />}
        navigation={<div className="settings-seg icon-seg archive-scope" role="group" aria-label="会话列表范围">
              <button
                className={archivedMode ? "" : "on"}
                aria-pressed={!archivedMode}
                aria-label="未归档"
                title="未归档"
                onClick={() => navigate({ view: "sessions", scope: "unarchived" })}
              >
                <Icon name="chat" />
              </button>
              <button
                className={archivedMode ? "on" : ""}
                aria-pressed={archivedMode}
                aria-label="已归档"
                title="已归档"
                onClick={() => navigate({ view: "sessions", scope: "archived" })}
              >
                <Icon name="archive" />
              </button>
            </div>}
        actions={<>
            {archivedMode ? (
              <button
                className="btn ghost icon-button danger"
                aria-label="删除全部"
                title="删除全部已归档会话"
                disabled={!sessions?.length || bulkPurgeBusy || unarchiveBusy || archiveBusy}
                onClick={() => setBulkPurgeOpen(true)}
              >
                <Icon name="trash" />
              </button>
            ) : (
              <button
                className="btn ghost icon-button"
                aria-label="新建会话"
                title="新建会话"
                onClick={() => navigate({ view: "new-session" })}
              >
                <Icon name="plus" />
              </button>
            )}
          </>
        }
      />

      <div className="board-scroll" ref={scrollRef}>
          <BoardToolbar board={board} searchLabel="搜索会话" placeholder="搜索标题、目录、源文件或会话 ID"
            workspaces={workspaces} groups={[
              { key: "project", label: "项目", options: [
                { value: "none", label: "无项目" },
                ...match("workspace", "local") ? projects.map(p => ({ value: p.id, label: p.name })) : [],
                ...archivedMode ? [] : linkedProjects.filter(p => match("workspace", p.route.origin)).map(p => ({
                  value: p.ref_id, label: p.title, icon: <DeviceMark name={p.name} origin={p.route.origin}/> })),
              ] },
              { key: "tool", label: "运行工具", options: Object.entries(AGENT_TOOL_LABELS).map(([value, label]) => ({ value, label })) },
              liveFilter,
            ]}/>

          <ObjectSearchFeedback search={search} />
          {board.filters.live && terminalError && match("workspace", "local") && <p role="alert">无法读取本机终端状态</p>}
          <BoardLoading loading={sessions === null && !loadFailed} viewMode={viewMode} />
          {loadFailed && loadFailedState}
          {shown !== null && shown.length + linked.length === 0 && total === 0 && !loadFailed && (
            <EmptyState
              title={archivedMode ? "还没有已归档的会话" : emptyTitle}
              hint={archivedMode ? "归档的会话会显示在这里，可以取消归档或永久删除。" : emptyHint}
              actions={!archivedMode ? (
                <>
                  <button className="btn small" onClick={() => navigate({ view: "agent-tools" })}>
                    配置会话来源
                  </button>
                  <button className="btn small" onClick={() => navigate({ view: "new-session" })}>新建会话</button>
                </>
              ) : undefined}
            />
          )}
          {shown !== null && shown.length + linked.length === 0 && total > 0 && (
            <EmptyState
              title="没有符合当前筛选条件的会话"
              hint={query.trim()
                ? `没有匹配「${query.trim()}」的会话。可以换个关键词，或直接清除筛选。`
                : "调整或清除筛选条件即可看到全部会话。"}
            />
          )}
          {shown !== null && shown.length + linked.length > 0 && (
            <SessionCards
              sessions={shown}
              linked={linked} terminals={terminals} sort={board.sort} reverse={board.reverse}
              projectNameById={projectNameById}
              viewMode={viewMode}
              onOpen={id => {
                const s = shown.find(row => row.id === id);
                navigate({ view: "session", sessionId: id,
                  entry: s && !s.archived_at && capsOf(s.agent, s.source_kind).terminal ? "conversation" : undefined,
                  initialTitle: sessionDisplayTitle(s?.title), initialTool: s?.agent });
              }}
              onResume={continueSessionDesktopWithToast}
              onArchive={setArchiveSessionId}
              onRestore={(id) => { const target = sessions?.find((s) => s.id === id); if (target) void unarchive(target); }}
              onDelete={setPurgeSessionId}
              busy={bulkPurgeBusy || unarchiveBusy || archiveBusy}
              navigate={navigate}
            />
          )}
      </div>

      {archiveTarget && (
        <Modal
          title="归档"
          onClose={() => { if (!archiveBusy) setArchiveSessionId(null); }}
        >
          <p style={{ margin: "0 0 10px", maxWidth: "72ch" }}>
            <b>{sessionDisplayTitle(archiveTarget.title)}</b> 会移至「已归档」，归档后不能通过 NoEnding 继续。仍可同步和搜索历史消息。
          </p>
          <div className="card hairline" style={{ marginBottom: 12 }}>
            <p style={{ margin: 0 }}>运行工具 原始会话不会被删除，之后可以从已归档恢复。</p>
          </div>
          <DialogActions>
            <button className="btn" onClick={() => setArchiveSessionId(null)} disabled={archiveBusy}>取消</button>
            <button className="btn primary" onClick={archive} disabled={archiveBusy}>
              {archiveBusy ? "处理中…" : "归档"}
            </button>
          </DialogActions>
        </Modal>
      )}

      {archivedMode && bulkPurgeOpen && sessions && sessions.length > 0 && (
        <Modal
          title="删除全部"
          onClose={() => { if (!bulkPurgeBusy) setBulkPurgeOpen(false); }}
        >
          <p style={{ margin: "0 0 10px", maxWidth: "72ch" }}>
            确定要删除已归档的 <b>{sessions.length} 个会话</b> 的本地数据吗？
          </p>
          <div className="badge warn" style={{ display: "inline-block", marginBottom: 10 }}>
            只删除 NoEnding 本地数据，不会删除 AgentTool 数据。
          </div>
          <p className="small" style={{ margin: "0 0 14px", maxWidth: "72ch" }}>
            每个会话都会删除 NoEnding 的本地副本；源文件不会被删除，所以源仍存在的会话
            会在后续同步中作为<b>新会话</b>重新入库（新 ID）。
          </p>
          <DialogActions>
            <button className="btn" onClick={() => setBulkPurgeOpen(false)} disabled={bulkPurgeBusy}>取消</button>
            <button className="btn danger" onClick={bulkPurge} disabled={bulkPurgeBusy}>
              {bulkPurgeBusy ? "删除中…" : "删除全部"}
            </button>
          </DialogActions>
        </Modal>
      )}

      {purgeSessionId && (
        <PermanentDeleteModal
          sessionId={purgeSessionId}
          onClose={() => { setPurgeSessionId(null); refresh(); }}
          onDeleted={() => { sessionsCache.normalSessions = null; sessionsCache.archivedSessions = null; setPurgeSessionId(null); refresh(); }}
        />
      )}
    </div>
  );
}
