import { DetailLayout, DetailPanelProvider } from "../../components/DetailLayout";
import { recentFirst } from "../../components/detailOrder";
import { DetailFields, DetailIdentifiers, DetailList, DetailListRow, DetailSection } from "../../components/DetailSection";
import CompactPath from "../../components/CompactPath";
import DialogActions from "../../components/DialogActions";
import { removedTargets } from "../../app/removedTargets";
import Icon from "../../components/Icon";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { api } from "../../api";
import PageHeader from "../../layout/PageHeader";
import { Field, submitsOnEnter, timeAgo, useRefreshSignal, Modal, openPath, openRemoteUrl } from "../../components/common";
import { BranchName, branchChanges, cleanupLabels, developmentLabels } from "../workstreams/development";
import { GitStateBadge, MissingBadge, PathError } from "../workstreams/WorkspacePaths";
import SkillScopeConfig from "../skills/SkillScopeConfig";
import GuideSection from "../agents/GuideSection";
import ProjectLifecycleActions from "./ProjectLifecycleActions";
import { clearProjectCardsCache } from "./projectCardsCache";
import { showToast } from "../../components/Toast";
import SessionMiniList from "../sessions/SessionMiniList";
import { formatDateTime } from "../sessions/SessionTable";
import NewProjectSessionButton from "../sessions/NewProjectSessionButton";
import WorkstreamFormModal from "../workstreams/WorkstreamFormModal";
import { clearWorkstreamCardsCache } from "../workstreams/useWorkstreamCards";
import { notifyDataChanged } from "../../app/routes";
import { httpsRemoteUrl } from "./remoteUrl";
import { projectKindLabels, projectPurposeLabels, offersNewSession } from "./projectKind";
import { cleanupItemWorktree, listItemWorktrees, type ItemWorktree } from "./itemWorktrees";
import {
  type ProjectAgent,
  type ProjectDetailData,
  type ProjectFileRoots,
} from "../../types";
import type { Route } from "../../app/routes";

/**
 * Project Detail：一次 `get_project_detail` 读到全部真相——它拥有的 WorkspacePaths、
 * 经由这些路径到达的 Workstreams，以及 cwd 落在这些路径上的
 * Sessions 通过工作目录关联到项目。
 * 项目事实由目录派生。
 */
import { projectDetailCache } from "./projectDetailCache";
import { useLoadingDelay } from "../../hooks/useLoadingDelay";

export default function ProjectDetail({ projectId, initialTitle, navigate, fromAgents, fileRootId }: {
  fileRootId?: string;
  projectId: string;
  initialTitle?: string;
  navigate: (r: Route) => void;
  fromAgents?: boolean;
}) {
  const [data, setData] = useState<ProjectDetailData | null>(() => {
    const cached = projectDetailCache.get(projectId);
    if (fileRootId && !cached?.workspace_paths.some(path => path.id === fileRootId)) return null;
    return cached ?? null;
  });
  const [earlyRoots, setEarlyRoots] = useState<ProjectFileRoots>();
  const [inspect, setInspect] = useState(!fileRootId);
  const scopeKey = `project:${projectId}`;
  // Cold branch jumps only need the registered roots. The full detail read
  // below stays authoritative, even if this lighter read fails or finishes late.
  useEffect(() => {
    if (!fileRootId || data) return;
    let active = true;
    void api.getProjectFileRoots(projectId).then(roots => {
      if (active && roots?.project.id === projectId && roots.workspace_paths.some(path => path.id === fileRootId)
        && !removedTargets.projects.has(projectId)) setEarlyRoots(roots);
    }).catch(() => {});
    return () => { active = false; };
  }, [fileRootId, projectId, data]);
  const [gone, setGone] = useState(false);
  const [failure, setFailure] = useState("");
  const showSkeleton = useLoadingDelay(data === null && failure === "" && !gone);
  const [renaming, setRenaming] = useState(false);
  const [newTaskOpen, setNewTaskOpen] = useState(false);
  const [nameInput, setNameInput] = useState("");
  const [renameError, setRenameError] = useState("");
  const [renameBusy, setRenameBusy] = useState(false);
  const [confirmCleanup, setConfirmCleanup] = useState(false);
  const [cleanupBusy, setCleanupBusy] = useState(false);
  const [fileRequest, setFileRequest] = useState(() => fileRootId ? { rootId: fileRootId } : null);
  const [itemWorktrees, setItemWorktrees] = useState<ItemWorktree[]>([]);
  const [itemWorktreeError, setItemWorktreeError] = useState("");
  const [cleanupWorktreeTarget, setCleanupWorktreeTarget] = useState<ItemWorktree | null>(null);
  const [cleanupWorktreeBusy, setCleanupWorktreeBusy] = useState(false);
  const worktreeReadSeq = useRef(0);
  const cleanupBusyRef = useRef(false);
  const [refreshingPaths, setRefreshingPaths] = useState(false);
  const pathRefresh = useRef<symbol | null>(null);
  const currentProjectId = useRef(projectId);
  currentProjectId.current = projectId;
  const renameBusyRef = useRef(false);
  const seqRef = useRef(0);

  const refresh = useCallback(() => {
    const seq = ++seqRef.current;
    api.getProjectDetail(projectId)
      .then((d) => {
        if (seq !== seqRef.current) return;
        if (removedTargets.projects.has(projectId)) return;
        projectDetailCache.set(projectId, d);
        setData(d);
        setGone(false);
        setFailure("");
      })
      .catch((e) => {
        if (seq !== seqRef.current) return;
        const text = String(e);
        setFailure(text);
        // 只按「Project <id> 不存在」判定已消失，其余一律当作读取失败——
        // 猜错的代价是让用户以为自己的 Project 没了。
        const isGone = text.includes(`Project ${projectId} 不存在`);
        if (isGone) {
          projectDetailCache.delete(projectId);
        }
        setGone(isGone);
      });
  }, [projectId]);

  useEffect(() => {
    refresh();
    return () => { ++seqRef.current; };
  }, [refresh]);
  useEffect(() => setConfirmCleanup(false), [projectId]);
  useRefreshSignal(refresh);

  const refreshItemWorktrees = useCallback(() => {
    if (!inspect) return;
    const seq = ++worktreeReadSeq.current;
    listItemWorktrees(projectId)
      .then(rows => {
        if (seq !== worktreeReadSeq.current) return;
        setItemWorktrees(rows);
        setItemWorktreeError("");
      })
      .catch(error => {
        if (seq !== worktreeReadSeq.current) return;
        setItemWorktreeError(String(error));
      });
  }, [projectId, inspect]);
  useEffect(() => {
    setItemWorktrees([]);
    setItemWorktreeError("");
    setCleanupWorktreeTarget(null);
    refreshItemWorktrees();
    return () => { ++worktreeReadSeq.current; };
  }, [refreshItemWorktrees]);
  useRefreshSignal(refreshItemWorktrees);

  const refreshPaths = useCallback(async (manual: boolean) => {
    if (pathRefresh.current) return;
    const request = Symbol();
    pathRefresh.current = request;
    setRefreshingPaths(true);
    try {
      const result = await api.refreshProjectPaths(projectId, manual);
      if (!result.refreshed) return;
      clearProjectCardsCache();
      notifyDataChanged(["projects", "sessions"]);
      if (pathRefresh.current !== request || removedTargets.projects.has(projectId)) return;
      if (manual && result.failed) showToast(`${result.failed} 个工作目录检查失败`);
      if (result.moved_to) {
        projectDetailCache.delete(projectId);
        navigate({ view: "project", projectId: result.moved_to, fromAgents });
      }
    } catch (error) {
      if (manual && pathRefresh.current === request) showToast(`刷新工作目录失败：${String(error)}`);
    } finally {
      if (pathRefresh.current === request) {
        pathRefresh.current = null;
        setRefreshingPaths(false);
      }
    }
  }, [projectId, fromAgents, navigate]);

  useEffect(() => {
    if (inspect) void refreshPaths(false);
    return () => { pathRefresh.current = null; };
  }, [refreshPaths, inspect]);

  const detail = data;
  const project = detail?.project ?? null;
  const agent = detail?.agent;
  const agentView = Boolean(agent);
  const relatedTasks = detail?.workstreams ?? [];
  const icon = (detail ? agentView : fromAgents) ? "spark" : "project";
  const archiveBoard: Route = { view: "projects", scope: "archived", ...(agentView && { agentOnly: true }) };
  const onAgentSaved = (updated: ProjectAgent) => {
    if (removedTargets.projects.has(projectId)) return;
    ++seqRef.current;
    setData(current => {
      if (!current?.agent) return current;
      const next = { ...current, agent: { ...current.agent, agents: updated.agents } };
      projectDetailCache.set(projectId, next);
      return next;
    });
    clearProjectCardsCache();
    notifyDataChanged(["projects"]);
  };
  useEffect(() => {
    setNewTaskOpen(false);
  }, [projectId]);

  const sortedWorkspacePaths = useMemo(() => {
    if (!detail) return [];
    return detail.workspace_paths.filter(path => path.id !== detail.agent?.workspace_path_id).sort((a, b) => {
      const aMain = a.git_kind === "main" ? 0 : 1;
      const bMain = b.git_kind === "main" ? 0 : 1;
      if (aMain !== bMain) return aMain - bMain;
      return a.canonical_path.localeCompare(b.canonical_path);
    });
  }, [detail]);
  const archivePath = agent && detail?.workspace_paths.find(path => path.id === agent.workspace_path_id);
  const itemWorktreeByRoot = useMemo(
    () => new Map(itemWorktrees.map(worktree => [worktree.root_id, worktree])),
    [itemWorktrees],
  );

  const displayedSessions = detail?.sessions ?? [];
  let latestActivity: string | null = null;
  if (agentView) {
    let latestTimestamp = -Infinity;
    for (const session of displayedSessions) {
      const activity = session.last_activity_at ?? session.started_at;
      if (!activity) continue;
      const timestamp = Date.parse(activity);
      if (timestamp > latestTimestamp) {
        latestTimestamp = timestamp;
        latestActivity = activity;
      }
    }
  }
  const unusedMissingPaths = detail?.workspace_paths.filter(path => {
    if (path.exists || path.id === agent?.workspace_path_id || itemWorktreeByRoot.has(path.id)) return false;
    if (detail.cleanable_missing_path_ids) {
      return detail.cleanable_missing_path_ids.includes(path.id);
    }
    return !detail.sessions.some(session => session.workspace_path_id === path.id);
  }) ?? [];
  const cleanup = async () => {
    if (cleanupBusyRef.current) return;
    cleanupBusyRef.current = true; setCleanupBusy(true);
    try {
      const count = await api.cleanMissingProjectPaths(projectId);
      clearProjectCardsCache();
      if (currentProjectId.current === projectId) {
        setConfirmCleanup(false);
        refresh();
      }
      notifyDataChanged(["projects"]);
      showToast(`已清理 ${count} 个失效目录登记`);
    } catch (error) {
      showToast(`清理失败：${String(error)}`);
    } finally {
      cleanupBusyRef.current = false; setCleanupBusy(false);
    }
  };
  const cleanupAllowed = cleanupWorktreeTarget && !itemWorktreeError &&
    itemWorktreeByRoot.get(cleanupWorktreeTarget.root_id)?.active === false;
  const cleanupWorktree = async () => {
    const target = cleanupWorktreeTarget;
    if (!target || cleanupWorktreeBusy || !cleanupAllowed || !target.root_id) return;
    setCleanupWorktreeBusy(true);
    try {
      await cleanupItemWorktree(projectId, target.root_id);
      if (currentProjectId.current !== projectId) return;
      setCleanupWorktreeTarget(null);
      refreshItemWorktrees();
      refresh();
      clearProjectCardsCache();
      notifyDataChanged(["projects"]);
      clearWorkstreamCardsCache();
      showToast("工作树已清理");
    } catch (error) {
      if (currentProjectId.current === projectId) showToast(`清理工作树失败：${String(error)}`);
    } finally {
      setCleanupWorktreeBusy(false);
    }
  };

  const commitRename = async () => {
    const next = nameInput.trim();
    if (project === null || renameBusyRef.current) return;
    if (next === "") {
      setRenameError("名字不能为空");
      return;
    }
    if (next === project.name) {
      setRenaming(false);
      return;
    }
    renameBusyRef.current = true;
    setRenameBusy(true);
    setRenameError("");
    try {
      const renamed = await api.renameProject(project.id, next);
      setData((cur) => {
        const nextData = cur ? { ...cur, project: renamed } : cur;
        if (nextData && !removedTargets.projects.has(projectId)) projectDetailCache.set(projectId, nextData);
        return nextData;
      });
      setRenaming(false);
      clearProjectCardsCache();
      notifyDataChanged(["projects"]);
    } catch (e) {
      // 失败留在弹窗里说原因：静默关闭会让用户以为已经改好了。
      console.error(e);
      setRenameError(`重命名失败：${String(e)}`);
    } finally {
      renameBusyRef.current = false;
      setRenameBusy(false);
    }
  };

  if (detail === null || project === null) {
    if (failure === "" && !gone) {
      if (earlyRoots && earlyRoots.project.id === projectId) {
        // Preserve this layout across the handoff so the file tree and its
        // outstanding request survive the arrival of tasks and sessions.
        return <DetailPanelProvider kind="project" fileRequest={fileRequest} onShowDetails={() => setInspect(true)}
          fileContext={{project: earlyRoots, scopeKey}}>
          <div className="main project-detail detail-page">
            <PageHeader title={earlyRoots.project.name} icon={<Icon name={icon} />} />
            <DetailLayout panel={null}>{showSkeleton && <p className="muted" role="status">正在读取项目资料…</p>}</DetailLayout>
          </div>
        </DetailPanelProvider>;
      }
      return (
        <div className="main project-detail" role="status">
          <PageHeader
            title={initialTitle ?? ""} icon={<Icon name={icon} />}
          />
          {showSkeleton && (
            <div style={{ display: "flex", flexDirection: "column", gap: 16, marginTop: 16 }}>
              <div className="skeleton" style={{ height: 100, borderRadius: "var(--radius-lg)" }} />
              <div className="skeleton" style={{ height: 160, borderRadius: "var(--radius-lg)" }} />
            </div>
          )}
        </div>
      );
    }
    return (
      <div className="main project-detail">
        <PageHeader
          title={initialTitle ?? ""} icon={<Icon name={icon} />}
        >
          {failure !== "" && <PathError text={failure} />}
          {gone && (
            <p className="muted small">
              项目已被永久删除或合并到其他项目。
            </p>
          )}
          {!gone && failure !== "" && (
            <p className="muted small">
              这通常只是读取失败，不代表项目不见了。下面的按钮会重新读一次真实状态。
            </p>
          )}
          <div className="invite">
            <button className="btn small" onClick={refresh}>重试</button>
          </div>
        </PageHeader>
      </div>
    );
  }


  const refreshButton = <button type="button" className="btn ghost icon-button small"
    title="刷新工作目录" aria-label="刷新工作目录" disabled={refreshingPaths}
    onClick={() => { refreshItemWorktrees(); void refreshPaths(true); }}>
    <Icon name="refresh" />
  </button>;

  return (
    <DetailPanelProvider kind="project" fileRequest={fileRequest} onShowDetails={() => setInspect(true)}
      fileContext={project.id === projectId ? { project: detail, scopeKey } : null}><div className="main project-detail detail-page">
      <PageHeader
        title={project.name} icon={<Icon name={icon} />}
        actions={
          <>
          <button className="btn ghost icon-button" title="重命名" aria-label="重命名"
            onClick={() => { setNameInput(project.name); setRenameError(""); setRenaming(true); }}>
            <Icon name="edit" />
          </button>
          <ProjectLifecycleActions menu project={{ ...project, purpose: detail.purpose, is_agent: Boolean(agent), session_count: detail.sessions.length }}
            onChanged={() => { clearProjectCardsCache(); refresh(); }}
            replacement={agentView ? archiveBoard : undefined}
            onDeleted={() => navigate(archiveBoard)} />
          </>
        }
      />

      <DetailLayout panel={inspect && <>
        {agent && (
          <DetailSection sectionId="agent-archive" label="档案" title={<><Icon name="folder" /><span>档案</span></>}
            actions={sortedWorkspacePaths.length === 0 && refreshButton}>
            <DetailFields>
              <Field label="智能体 ID" copyValue={agent.id}><code>{agent.id}</code></Field>
              <Field label="创建时间">
                <time dateTime={project.created_at}>{formatDateTime(project.created_at)}</time>
              </Field>
              <Field label="最近活跃时间">
                {latestActivity
                  ? <time dateTime={latestActivity}>{formatDateTime(latestActivity)}</time>
                  : "暂无活跃记录"}
              </Field>
              <Field label="档案目录" copyValue={archivePath?.canonical_path}
                action={agent.archive_error ? <span className="badge warn">{agent.archive_error}</span>
                  : archivePath && !archivePath.exists && <MissingBadge />}>
                {archivePath?.exists && !agent.archive_error ? (
                  <button type="button" className="link mono" title={archivePath.canonical_path} aria-label="打开档案目录"
                    onClick={() => void openPath(archivePath.canonical_path)}>{archivePath.canonical_path}</button>
                ) : archivePath ? <span className="mono">{archivePath.canonical_path}</span> : "尚未登记"}
              </Field>
            </DetailFields>
          </DetailSection>
        )}
        <DetailSection sectionId={agent ? "agent-properties" : "properties"} label="属性" defaultExpanded={!agent} title={<>
          <Icon name="info" /><span>属性</span>
        </>}>
          <DetailFields>
            <Field label="类型与状态">
              <div className="row detail-field-badges">
                <span className={`badge ${detail.kind === "git" ? "accent" : ""}`}>
                  {projectKindLabels[detail.kind]}
                </span>
                {detail.purpose && <span className="badge accent">{projectPurposeLabels[detail.purpose]}</span>}
                <span className="badge">{project.visibility === "archived" ? "已归档" : "未归档"}</span>
                {project.name_customized && <span className="small muted">自定义名称</span>}
              </div>
            </Field>
            {agent && <Field label="项目 ID" copyValue={project.id}><code>{project.id}</code></Field>}
            {detail.remote_url && (
              <Field label="远程仓库">
              <a
                className="path-link small muted mono"
                href={httpsRemoteUrl(detail.remote_url)}
                style={{ display: "block", overflowWrap: "anywhere" }}
                title="在浏览器打开远程仓库"
                onClick={(e) => {
                  e.preventDefault();
                  void openRemoteUrl(httpsRemoteUrl(detail.remote_url!));
                }}
                onKeyDown={(e) => {
                  if (e.key === "Enter" || e.key === " ") {
                    e.preventDefault();
                    void openRemoteUrl(httpsRemoteUrl(detail.remote_url!));
                  }
                }}
              >
                {httpsRemoteUrl(detail.remote_url)}
              </a>
              </Field>
            )}
          </DetailFields>
        </DetailSection>
        {(!agent || sortedWorkspacePaths.length > 0) && (
          <DetailSection sectionId="workspace-paths" label={agent ? "关联目录" : "工作目录"} className="project-workspace-paths" title={<>
              <Icon name="folder" />
              <span>{agent ? "关联目录" : "工作目录"}（{sortedWorkspacePaths.length}）</span>
            </>} actions={<>
              {sortedWorkspacePaths.length > 0 && refreshButton}
              {unusedMissingPaths.length > 0 && <button type="button" className="btn ghost icon-button small"
                title="清理失效目录" aria-label="清理失效目录" disabled={cleanupBusy} onClick={() => setConfirmCleanup(true)}>
                <Icon name="trash" />
              </button>}
            </>}>
            {sortedWorkspacePaths.length === 0 && <div className="detail-empty">这个项目目前没有登记目录。</div>}
            {itemWorktreeError && <div role="alert" className="small muted">
              工作树读取失败：{itemWorktreeError}{" "}
              <button type="button" className="link" onClick={refreshItemWorktrees}>重试</button>
            </div>}
            <DetailList label="工作目录列表">
              {sortedWorkspacePaths.map((p) => {
                const worktree = itemWorktreeByRoot.get(p.id);
                const taskTree = worktree?.item_id === "";
                const cleanupLabel = taskTree ? "清理任务工作树" : "清理临时工作树";
                const statusLabel = worktree?.active ? "执行中"
                  : worktree?.cleanup_status ? cleanupLabels[worktree.cleanup_status]
                  : worktree?.state ? developmentLabels[worktree.state] : worktree ? "待复查" : null;
                return (
                  <DetailListRow key={p.id} icon={<Icon name="folder" />}
                    title={<CompactPath path={p.canonical_path} />}
                    titleHint={p.canonical_path} onOpen={() => void openPath(p.canonical_path)}
                    description={worktree && <>
                      <BranchName branch={worktree.branch} target={worktree.merged_into ?? worktree.target} />
                      {branchChanges(worktree)}
                      {worktree.reason && <span className="development-reason flow-warn">{worktree.reason}</span>}
                    </>}
                    meta={<>
                      {!p.exists && <MissingBadge />}
                      {(!worktree || p.git_state === "missing") && <GitStateBadge state={p.git_state} kind={p.git_kind} />}
                      {worktree && <span className="badge">{taskTree ? "任务工作树" : "临时工作树"}</span>}
                      {statusLabel && <span className="task-state" data-state={statusLabel}>{statusLabel}</span>}
                    </>}
                    actions={<>
                      {worktree?.task_ids?.map(id => {
                        const title = relatedTasks.find(row => row.workstream.id === id)?.workstream.title;
                        return <button type="button" key={id} className="link truncate" title={title || id}
                          onClick={() => navigate({ view: "workstream", workstreamId: id, initialTitle: title })}>
                          {title || `任务 · ${id.slice(0, 8)}`}
                        </button>;
                      })}
                      {p.exists && <button type="button" className="btn ghost icon-button small"
                        title="在文件面板查看" aria-label={`在文件面板查看 ${p.canonical_path}`}
                        onClick={() => setFileRequest({ rootId: p.id })}><Icon name="file" /></button>}
                      {worktree && worktree.owned !== false && !worktree.active && <button type="button" className="btn ghost icon-button small"
                        title={cleanupLabel} aria-label={cleanupLabel} disabled={!!itemWorktreeError}
                        onClick={() => setCleanupWorktreeTarget(worktree)}><Icon name="trash" /></button>}
                    </>}
                  />
                );
              })}
            </DetailList>
          </DetailSection>
        )}
        {!agentView && <DetailIdentifiers label="标识与统计">
            <Field label="项目统计">
              {detail.workspace_paths.length} 个工作目录 ·{" "}
              {detail.workstreams.length} 个任务 · {detail.sessions.length} 个会话
            </Field>
            <Field label="项目 ID" copyValue={project.id}><code>{project.id}</code></Field>
            <Field label="创建时间">{timeAgo(project.created_at)}</Field>
        </DetailIdentifiers>}
        {/* 技能目录异步扫描，放在末尾避免推移其他分区。 */}
        <SkillScopeConfig projectId={projectId} navigate={navigate}
            workspacePaths={detail.workspace_paths.filter(path => path.exists).map(path => path.canonical_path)} />
      </>}>
          {project.id !== "noending-system" && <DetailSection sectionId="tasks" label="关联任务" title={<>
                <Icon name="tasks" />
                <span>关联任务（{relatedTasks.length}）</span>
              </>} actions={project.visibility !== "archived" && <button type="button" className="btn ghost icon-button small"
                title="新建任务" aria-label="新建任务" onClick={() => setNewTaskOpen(true)}>
                <Icon name="plus" />
              </button>}>
            {relatedTasks.length === 0 ? (
              <div className="detail-empty">未关联任何任务</div>
            ) : (
              <DetailList label="关联任务列表">
                {recentFirst(relatedTasks, row => row.workstream.updated_at).map(({ workstream: w }) => (
                  <DetailListRow key={w.id} icon={<Icon name="tasks" />}
                    title={w.title} titleHint={w.title}
                    onOpen={() => navigate({ view: "workstream", workstreamId: w.id, initialTitle: w.title })}
                    meta={w.visibility === "archived" && <span className="badge warn">已归档</span>}
                  />
                ))}
              </DetailList>
            )}
          </DetailSection>}
          <DetailSection sectionId="sessions" label="会话" className="project-sessions-section" title={<>
                <Icon name="chat" />
                <span>会话（{displayedSessions.length}）</span>
              </>} actions={project.visibility !== "archived" && offersNewSession(detail) && (
                <NewProjectSessionButton projectId={project.id} navigate={navigate} preferArchive={agentView} />
              )}>
            <SessionMiniList sessions={displayedSessions}
              describe={agent ? session => session.workspace_path_id !== agent.workspace_path_id && session.cwd
                ? <CompactPath path={session.cwd} /> : null : undefined}
              emptyText={agentView ? "这个智能体还没有会话。" : "这个项目下还没有会话。"} navigate={navigate} />
          </DetailSection>
        {project.id !== "noending-system" && <GuideSection key={project.id}
          scope={{ kind: agent ? "agent" : "project", project_id: project.id }}
          archived={project.visibility === "archived"}
          agent={agent ? { profile: agent, onSaved: onAgentSaved, onRefresh: refresh } : undefined} />}
      </DetailLayout>


      {newTaskOpen && (
        <WorkstreamFormModal
          key={projectId}
          initialProjectId={projectId}
          projects={[{ id: project.id, name: project.name, is_agent: Boolean(agent) }]}
          onClose={() => setNewTaskOpen(false)}
          onCreated={() => {
            clearProjectCardsCache();
            clearWorkstreamCardsCache();
            notifyDataChanged([]);
          }}
        />
      )}

      {renaming && (
        <Modal title={agent ? "重命名智能体" : "重命名项目"} onClose={() => setRenaming(false)}>
          <label className="field"><span>名称</span>
            <input type="text" value={nameInput} autoFocus
              onChange={(e) => { setNameInput(e.target.value); setRenameError(""); }}
              onKeyDown={(e) => submitsOnEnter(e) && commitRename()} /></label>
          {renameError && (
            <div className="badge warn" style={{ marginBottom: 10, overflowWrap: "anywhere" }}>{renameError}</div>
          )}
          <DialogActions>
            <button className="btn" onClick={() => setRenaming(false)} disabled={renameBusy}>取消</button>
            <button className="btn primary" onClick={commitRename}
              disabled={renameBusy || nameInput.trim() === ""}>
              {renameBusy ? "保存中…" : "保存"}
            </button>
          </DialogActions>
        </Modal>
      )}
      {confirmCleanup && <Modal title="清理失效目录？" onClose={() => { if (!cleanupBusyRef.current) setConfirmCleanup(false); }}>
        <p>清理 {unusedMissingPaths.length} 个缺失且没有会话引用的目录登记？</p>
        <p className="small muted">仅移除 NoEnding 中的登记，不删除磁盘内容，项目本身保留。执行时会重新检查目录及会话引用。</p>
        <DialogActions>
          <button type="button" className="btn" disabled={cleanupBusy} onClick={() => setConfirmCleanup(false)}>取消</button>
          <button type="button" className="btn danger" disabled={cleanupBusy} onClick={() => void cleanup()}>{cleanupBusy ? "清理中…" : "清理"}</button>
        </DialogActions>
      </Modal>}
      {cleanupWorktreeTarget && <Modal title={cleanupWorktreeTarget.item_id === "" ? "清理任务工作树？" : "清理临时工作树？"} onClose={() => {
        if (!cleanupWorktreeBusy) setCleanupWorktreeTarget(null);
      }}>
        <p>清理 <span className="mono">{cleanupWorktreeTarget.path}</span>？</p>
        <p className="small muted">系统会复核分支是否已合并、目录是否干净且无人使用。条件不满足时会保留工作树并说明原因，不会强制删除用户文件。</p>
        {!cleanupAllowed && <p role="alert" className="small flow-warn">工作树状态已变化，请刷新工作目录后重试。</p>}
        <DialogActions>
          <button type="button" className="btn" disabled={cleanupWorktreeBusy}
            onClick={() => setCleanupWorktreeTarget(null)}>取消</button>
          <button type="button" className="btn danger" disabled={cleanupWorktreeBusy || !cleanupAllowed}
            onClick={() => void cleanupWorktree()}>{cleanupWorktreeBusy ? "清理中…" : "清理"}</button>
        </DialogActions>
      </Modal>}
    </div></DetailPanelProvider>
  );
}
