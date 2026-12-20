import { DeviceMark } from "../workspaces/linked";
import { matchesLinked, useLinkedItems } from "../workspaces/LinkedItems";
import BoardLoading from "../../components/BoardLoading";
import BoardToolbar from "../../components/BoardToolbar";
import DialogActions from "../../components/DialogActions";
import { useObjectMatches, ObjectSearchFeedback } from "../search/useObjectMatches";
import { EVT_REMOVED, removedTargets } from "../../app/removedTargets";
import { useViewState, useViewScroll, useViewPreference, preferenceValues } from "../../hooks/useViewState";
import { useCallback, useEffect, useMemo, useState } from "react";
import "./sessions.css";
import { api } from "../../api";
import { continueSessionDesktopWithToast } from "./continueDesktop";

import PageHeader from "../../layout/PageHeader";
import EmptyState from "../../components/EmptyState";
import Icon from "../../components/Icon";
import CustomSelect from "../../components/CustomSelect";
import { Modal, useRefreshSignal } from "../../components/common";
import { showToast } from "../../components/Toast";
import SessionCards, {
  sessionDisplayTitle,
} from "./SessionTable";
import PermanentDeleteModal from "./PermanentDeleteModal";
import { AGENT_TOOL_LABELS, type AgentTool, type IngestSource, type Project, type SessionListItem } from "../../types";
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
  const [query, setQuery] = useViewState(`${statePrefix}.query`, "");
  const [agent, setAgent] = useViewPreference<"all" | AgentTool>(
    `${statePrefix}.agent`, "all", preferenceValues("all", ...Object.keys(AGENT_TOOL_LABELS) as AgentTool[]),
  );
  const [projectId, setProjectId] = useViewState(`${statePrefix}.projectId`, "all");
  const [viewMode, setViewMode] = useViewPreference<"cards" | "list">(`${statePrefix}.viewMode`, "cards", preferenceValues("cards", "list"));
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

  const filtersActive =
    query.trim() !== "" || agent !== "all" || projectId !== "all";

  const candidates = useMemo(() => sessions?.filter((s) => (agent === "all" ? true : s.agent === agent))
      // 和 Project 徽章同一个判据：只有存在物理锚点的行才算这个 Project 的成员。
      // 徽章说"历史标签，已不决定任何事"的行不能一边显示成无归属、一边又被筛进来
      .filter((s) =>
        projectId === "all" ? true : projectId === "none"
          ? !s.workspace_path_id || !s.project_id
          : !!s.workspace_path_id && s.project_id === projectId
      ) ?? null, [sessions, agent, projectId]);
  const candidateIds = useMemo(() => candidates?.map(item => item.id) ?? [], [candidates]);
  const search = useObjectMatches("session", query, sessions, candidateIds);
  const shown = useMemo(() => {
    if (!candidates || search.pending || search.error) return null;
    return candidates
      .filter((s) => !search.ids || search.ids.has(s.id))
      .sort((a, b) =>
        (b.last_activity_at ?? b.started_at ?? "").localeCompare(
          a.last_activity_at ?? a.started_at ?? "",
        ),
      );
  }, [candidates, search]);

  const directory = useLinkedItems("session");
  const linkedProjects = useLinkedItems("project");
  const selectedDevice = !archivedMode && linkedProjects.find(project => project.ref_id === projectId);
  const linked = useMemo(() => archivedMode ? [] : directory.filter(item =>
    (agent === "all" || item.agent === agent) && (projectId === "all" || item.projectKey === projectId)
    && matchesLinked(item, query)), [archivedMode, directory, agent, projectId, query]);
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

  const clearFilters = () => {
    setQuery("");
    setAgent("all");
    setProjectId("all");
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
      <PageHeader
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
          <button className="btn ghost small" onClick={() => navigate({view:"templates",tab:"schedule-templates"})}>指令模板</button>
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
          <BoardToolbar searchLabel="搜索会话" placeholder="搜索标题、目录、源文件或会话 ID…" query={query} onQueryChange={setQuery}>
          <div className="toolbar ws-controls">
            <div className="ws-controls-group">
              <div className="ws-control">
                <span className="muted small">运行工具</span>
                <CustomSelect
                  value={agent}
                  onChange={(val) => setAgent(val as "all" | AgentTool)}
                  ariaLabel="全部运行工具"
                  options={[
                    { value: "all", label: "全部运行工具" },
                    ...Object.entries(AGENT_TOOL_LABELS).map(([k, v]) => ({
                      value: k,
                      label: v,
                    })),
                  ]}
                />
              </div>
              <div className="ws-control">
                <span className="muted small">项目</span>
                <CustomSelect
                  value={projectId}
                  onChange={(val) => setProjectId(val)}
                  prefix={selectedDevice && <DeviceMark name={selectedDevice.name} origin={selectedDevice.route.origin} />}
                  ariaLabel="全部项目"
                  title="按工作目录所属项目筛选"
                  options={[
                    { value: "all", label: "全部项目" },
                    ...(!archivedMode ? linkedProjects.map(p => ({ value: p.ref_id, label: p.title, icon: <DeviceMark name={p.name} origin={p.route.origin} /> })) : []),
                    ...projects.map((p) => ({
                      value: p.id,
                      label: p.name,
                      icon: "project",
                    })),
                  ]}
                />
              </div>
              {filtersActive && (
                <button className="btn small ghost" onClick={clearFilters}>清除筛选</button>
              )}
            </div>

            <div className="ws-controls-meta">
              {shown && (
                <span className="muted small">
                  {filtersActive ? `显示 ${shown.length + linked.length} / 共 ${total} 项` : `共 ${shown.length + linked.length} 项`}
                </span>
              )}
              <div className="settings-seg icon-seg" role="group" aria-label="展示方式">
                <button
                  className={viewMode === "cards" ? "on" : ""}
                  aria-pressed={viewMode === "cards"}
                  aria-label="卡片视图"
                  title="卡片视图"
                  onClick={() => setViewMode("cards")}
                >
                  <Icon name="grid" />
                </button>
                <button
                  className={viewMode === "list" ? "on" : ""}
                  aria-pressed={viewMode === "list"}
                  aria-label="列表视图"
                  title="列表视图"
                  onClick={() => setViewMode("list")}
                >
                  <Icon name="list" />
                </button>
              </div>
            </div>
          </div>

          </BoardToolbar>

          <ObjectSearchFeedback search={search} />
          <BoardLoading loading={sessions === null && !loadFailed} viewMode={viewMode} />
          {loadFailed && loadFailedState}
          {shown !== null && shown.length + linked.length === 0 && (sessions?.length ?? 0) === 0 && !loadFailed && (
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
          {shown !== null && shown.length + linked.length === 0 && (sessions?.length ?? 0) > 0 && (
            <EmptyState
              title="没有符合当前筛选条件的会话"
              hint={query.trim()
                ? `没有匹配「${query.trim()}」的会话。可以换个关键词，或直接清除筛选。`
                : "调整或清除筛选条件即可看到全部会话。"}
              actions={<button className="btn small" onClick={clearFilters}>清除筛选</button>}
            />
          )}
          {shown !== null && shown.length + linked.length > 0 && (
            <SessionCards
              sessions={shown}
              linked={linked}
              projectNameById={projectNameById}
              viewMode={viewMode}
              onOpen={(id) => { const s = shown.find(s => s.id === id); navigate({ view: "session", sessionId: id, initialTitle: sessionDisplayTitle(s?.title), initialTool: s?.agent }); }}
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
            <b>{sessionDisplayTitle(archiveTarget.title)}</b> 会移至「已归档」，归档后不能通过 NoEnding 继续。搜索、同步和摘要更新保持可用。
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
            会在后续同步中作为<b>新会话</b>重新入库（新 id、无摘要）。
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
