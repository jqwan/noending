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
import { GitStateBadge, MissingBadge, PathError } from "../workstreams/WorkspacePaths";
import SkillScopeConfig from "../skills/SkillScopeConfig";
import AgentHeartbeats from "../agents/AgentHeartbeats";
import ProjectAgentSection from "../agents/ProjectAgentSection";
import AgentPublicCard from "../agents/AgentPublicCard";
import ProjectLifecycleActions from "./ProjectLifecycleActions";
import { clearProjectCardsCache } from "./projectCardsCache";
import { showToast } from "../../components/Toast";
import ProjectSummary from "./ProjectSummary";
import SessionMiniList from "../sessions/SessionMiniList";
import { MailboxComposer } from "../sessions/MailboxMessages";
import { sessionDisplayTitle } from "../sessions/sessionDisplay";
import { formatDateTime } from "../sessions/SessionTable";
import NewProjectSessionButton from "../sessions/NewProjectSessionButton";
import AgentTaskReplies from "../agents/AgentTaskReplies";
import WorkstreamFormModal from "../workstreams/WorkstreamFormModal";
import { clearWorkstreamCardsCache } from "../workstreams/useWorkstreamCards";
import { notifyDataChanged } from "../../app/routes";
import { httpsRemoteUrl } from "./remoteUrl";
import { projectKindLabels, projectPurposeLabels, offersNewSession } from "./projectKind";
import {
  type AgentFileName,
  type ProjectAgent,
  type ProjectDetailData,
} from "../../types";
import type { ProjectEntry, Route } from "../../app/routes";

/**
 * Project Detail：一次 `get_project_detail` 读到全部真相——它拥有的 WorkspacePaths、
 * 经由这些路径到达的 Workstreams，以及 cwd 落在这些路径上的
 * Sessions 通过工作目录关联到项目。
 * 项目事实由目录派生，当前摘要由用户主动更新或重新生成。
 */
import { projectDetailCache } from "./projectDetailCache";
import { useLoadingDelay } from "../../hooks/useLoadingDelay";

export default function ProjectDetail({ projectId, initialTitle, navigate, entry, fromAgents }: {
  projectId: string;
  initialTitle?: string;
  navigate: (r: Route) => void;
  entry?: ProjectEntry;
  fromAgents?: boolean;
}) {
  const [data, setData] = useState<ProjectDetailData | null>(() => projectDetailCache.get(projectId) ?? null);
  const [gone, setGone] = useState(false);
  const [failure, setFailure] = useState("");
  const showSkeleton = useLoadingDelay(data === null && failure === "" && !gone);
  const [renaming, setRenaming] = useState(false);
  const [recipient, setRecipient] = useState<{ agentId: string; id: string; label: string } | null>(null);
  const [newTaskOpen, setNewTaskOpen] = useState(false);
  const [nameInput, setNameInput] = useState("");
  const [renameError, setRenameError] = useState("");
  const [renameBusy, setRenameBusy] = useState(false);
  const [confirmCleanup, setConfirmCleanup] = useState(false);
  const [cleanupBusy, setCleanupBusy] = useState(false);
  const cleanupBusyRef = useRef(false);
  const [refreshingPaths, setRefreshingPaths] = useState(false);
  const [repairingArchive, setRepairingArchive] = useState(false);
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

  useEffect(refresh, [refresh]);
  useEffect(() => setConfirmCleanup(false), [projectId, entry]);
  useRefreshSignal(refresh);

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
    if (entry === "agent") {
      setRefreshingPaths(false);
      return;
    }
    void refreshPaths(false);
    return () => { pathRefresh.current = null; };
  }, [entry, refreshPaths]);

  const detail = data;
  const project = detail?.project ?? null;
  const agent = detail?.agent;
  const agentView = entry === "agent" && Boolean(agent);
  const relatedTasks = (agentView ? detail?.agent_workstreams : detail?.workstreams) ?? [];
  const taskSectionTitle = agentView ? "负责的任务" : "关联任务";
  const icon = (detail ? agentView : entry === "agent") ? "spark" : "project";
  const archiveBoard: Route = { view: "projects", scope: "archived", ...(fromAgents && { agentOnly: true }) };
  const onAgentSaved = (updated: ProjectAgent, file: AgentFileName | "card") => {
    if (removedTargets.projects.has(projectId)) return;
    ++seqRef.current;
    setData(current => {
      if (!current?.agent) return current;
      const next = { ...current, agent: { ...current.agent, [file]: updated[file],
        ...(file === "card" ? { specialty: updated.specialty, identity: updated.identity } : {}),
      } };
      projectDetailCache.set(projectId, next);
      return next;
    });
    clearProjectCardsCache();
    notifyDataChanged(["projects"]);
  };
  useEffect(() => {
    setNewTaskOpen(false);
  }, [projectId, entry]);

  const sortedWorkspacePaths = useMemo(() => {
    if (!detail) return [];
    return [...detail.workspace_paths].sort((a, b) => {
      const aMain = a.git_kind === "main" ? 0 : 1;
      const bMain = b.git_kind === "main" ? 0 : 1;
      if (aMain !== bMain) return aMain - bMain;
      return a.canonical_path.localeCompare(b.canonical_path);
    });
  }, [detail]);
  const archivePath = agent && detail?.workspace_paths.find(path => path.id === agent.workspace_path_id);
  const canRepairArchive = agentView && project?.visibility !== "archived"
    && (archivePath?.exists === false || agent?.agents.state === "missing"
      || agent?.card.state === "missing" || agent?.heartbeat.state === "missing");

  async function repairArchive() {
    if (!canRepairArchive || repairingArchive) return;
    setRepairingArchive(true);
    try {
      await api.prepareAgentFiles(projectId);
      clearProjectCardsCache();
      notifyDataChanged(["projects", "sessions"]);
    } catch (error) {
      showToast(`修复档案失败：${String(error)}`);
    } finally {
      setRepairingArchive(false);
    }
  }
  function directoryTrustReset(path: { id: string; canonical_path: string; exists: boolean }) {
    if (!path.exists || !/Macintosh|Mac OS X|Windows/.test(navigator.userAgent)) return null;
    const title = "重置内嵌终端的目录信任";
    return <button type="button" className="btn ghost icon-button small" title={title}
      aria-label={title + " · " + path.canonical_path}
      onClick={() => void api.resetDirectoryConfirmation(path.id).then(
        () => showToast("下次启动时将重新确认此目录，当前终端不受影响"),
        error => showToast(String(error)),
      )}><Icon name="shield" /></button>;
  }
  const displayedSessions = agentView
    ? detail?.sessions.filter(session => session.workspace_path_id === agent?.workspace_path_id && session.project_id === projectId) ?? []
    : detail?.sessions ?? [];
  const canWrite = agentView && archivePath?.project_id === projectId && project?.id === projectId
    && project.visibility === "normal" && !failure;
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
    if (path.exists) return false;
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
              项目已被永久删除或合并到其他项目。关联任务和会话不会因此被删除。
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


  const openEntry = (next?: ProjectEntry) => {
    if (next === entry) return;
    navigate({
      view: "project", projectId, initialTitle: project.name,
      ...(next && { entry: next }),
      ...(fromAgents && { fromAgents }),
    });
  };

  return (
    <DetailPanelProvider kind="project" fileContext={project.id === projectId
      ? { project: detail, scopeKey: `project:${projectId}` } : null}><div className="main project-detail detail-page">
      <PageHeader
        title={project.name} icon={<Icon name={icon} />}
        navigation={agent && <div className="settings-seg icon-seg" role="group" aria-label="项目子页">
          <button type="button" className={agentView ? "" : "on"} aria-pressed={!agentView}
            aria-label="项目详情" title="项目详情" onClick={() => openEntry()}>
            <Icon name="project" />
          </button>
          <button type="button" className={agentView ? "on" : ""} aria-pressed={agentView}
            aria-label="智能体详情" title="智能体详情" onClick={() => openEntry("agent")}>
            <Icon name="spark" />
          </button>
        </div>}
        actions={
          <>
          <button className="btn ghost icon-button" title="重命名" aria-label="重命名"
            onClick={() => { setNameInput(project.name); setRenameError(""); setRenaming(true); }}>
            <Icon name="edit" />
          </button>
          <ProjectLifecycleActions menu project={{ ...project, purpose: detail.purpose, is_agent: Boolean(agent), session_count: detail.sessions.length }}
            onChanged={() => { clearProjectCardsCache(); refresh(); }}
            replacement={fromAgents ? archiveBoard : undefined}
            onDeleted={() => navigate(archiveBoard)} />
          </>
        }
      />

      <DetailLayout panel={<>
        {agent && agentView && <AgentPublicCard key={`card-${agent.id}`} agent={agent} name={project.name} projectId={projectId}
            archived={project.visibility === "archived"} onSaved={onAgentSaved} onRefresh={refresh} />}
        {!agentView && (
          <DetailSection sectionId="properties" label="属性" title={<>
              <Icon name="info" />
              <span>属性</span>
            </>}>

            <DetailFields>
            <Field label="类型与状态">
            <div className="row detail-field-badges">
              <span className={`badge ${detail.kind === "git" ? "accent" : ""}`}>
                {projectKindLabels[detail.kind]}
              </span>
              {detail.purpose && <span className="badge accent">{projectPurposeLabels[detail.purpose]}</span>}
              {agent && <span className="badge accent">智能体</span>}
              <span className="badge">{project.visibility === "archived" ? "已归档" : "未归档"}</span>
              {project.name_customized && <span className="small muted">自定义名称</span>}
            </div>
            </Field>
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
        )}
        {agentView && agent ? (
          <DetailSection sectionId="agent-archive" label="档案" title={<><Icon name="folder" /><span>档案</span></>}
            actions={canRepairArchive && <button type="button" className="btn ghost icon-button small" title="修复档案"
              aria-label="修复档案" disabled={repairingArchive} onClick={() => void repairArchive()}>
              <Icon name="undo" />
            </button>}>
            <DetailFields>
              <Field label="创建时间">
                <time dateTime={project.created_at}>{formatDateTime(project.created_at)}</time>
              </Field>
              <Field label="最近活跃时间">
                {latestActivity
                  ? <time dateTime={latestActivity}>{formatDateTime(latestActivity)}</time>
                  : "暂无活跃记录"}
              </Field>
              <Field label="档案目录" copyValue={archivePath?.canonical_path}
                action={archivePath && (archivePath.exists ? directoryTrustReset(archivePath) : <MissingBadge />)}>
                {archivePath?.exists ? (
                  <button type="button" className="link mono" title={archivePath.canonical_path} aria-label="打开档案目录"
                    onClick={() => void openPath(archivePath.canonical_path)}>{archivePath.canonical_path}</button>
                ) : archivePath ? <span className="mono">{archivePath.canonical_path}</span> : "尚未登记"}
              </Field>
            </DetailFields>
          </DetailSection>
        ) : (
          <DetailSection sectionId="workspace-paths" label="工作目录" className="project-workspace-paths" title={<>
              <Icon name="folder" />
              <span>工作目录（{sortedWorkspacePaths.length}）</span>
            </>} actions={<>
              {sortedWorkspacePaths.length > 0 && <button type="button" className="btn ghost icon-button small"
                title="刷新工作目录" aria-label="刷新工作目录" disabled={refreshingPaths} onClick={() => void refreshPaths(true)}>
                <Icon name="refresh" />
              </button>}
              {unusedMissingPaths.length > 0 && <button type="button" className="btn ghost icon-button small"
                title="清理失效目录" aria-label="清理失效目录" disabled={cleanupBusy} onClick={() => setConfirmCleanup(true)}>
                <Icon name="trash" />
              </button>}
            </>}>
            {sortedWorkspacePaths.length === 0 && <div className="detail-empty">这个项目目前没有登记目录。</div>}
            <DetailList label="工作目录列表">
              {sortedWorkspacePaths.map((p) => (
                <DetailListRow key={p.id} icon={<Icon name="folder" />}
                  title={<CompactPath path={p.canonical_path} />}
                  titleHint={p.canonical_path} onOpen={() => void openPath(p.canonical_path)}
                  actions={directoryTrustReset(p)}
                  meta={<>
                    {!p.exists && <MissingBadge />}
                    <GitStateBadge state={p.git_state} kind={p.git_kind} />
                  </>}
                />
              ))}
            </DetailList>
          </DetailSection>
        )}
          {agentView && agent && <AgentHeartbeats key={agent.id} agentId={agent.id}
            archived={project.visibility === "archived"} sessions={displayedSessions} />}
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
        {!agentView && <ProjectSummary key={projectId} projectId={projectId} sessions={detail.sessions} />}
          <DetailSection sectionId="tasks" label={taskSectionTitle} title={<>
                <Icon name="tasks" />
                <span>{taskSectionTitle}（{relatedTasks.length}）</span>
              </>} actions={!agent && <button type="button" className="btn ghost icon-button small"
                title="新建任务" aria-label="新建任务" onClick={() => setNewTaskOpen(true)}>
                <Icon name="plus" />
              </button>}>
            {relatedTasks.length === 0 ? (
              <div className="detail-empty">{agentView ? "暂无负责的任务。" : "未关联任何任务"}</div>
            ) : (
              <DetailList label={`${taskSectionTitle}列表`}>
                {recentFirst(relatedTasks, row => row.workstream.updated_at).map(({ workstream: w }) => (
                  <DetailListRow key={w.id} icon={<Icon name="tasks" />}
                    title={w.title} titleHint={w.title}
                    onOpen={() => navigate({ view: "workstream", workstreamId: w.id, initialTitle: w.title })}
                    actions={agentView && agent && w.visibility === "normal" &&
                      <AgentTaskReplies taskId={w.id} agentId={agent.id} navigate={navigate} />}
                    meta={w.visibility === "archived" && <span className="badge warn">已归档</span>}
                  />
                ))}
              </DetailList>
            )}
          </DetailSection>
          <DetailSection sectionId="sessions" label="会话" className="project-sessions-section" title={<>
                <Icon name="chat" />
                <span>会话（{displayedSessions.length}）</span>
              </>} actions={project.visibility !== "archived" && offersNewSession(detail) && (
                <NewProjectSessionButton projectId={project.id} navigate={navigate} preferArchive={agentView} />
              )}>
            <SessionMiniList sessions={displayedSessions}
              onWrite={canWrite && agent ? s => setRecipient({
                agentId: agent.id, id: s.id, label: `${project.name} · ${sessionDisplayTitle(s.title)}`,
              }) : undefined}
              emptyText={agentView ? "这个智能体还没有会话。" : "这个项目下还没有会话。"} navigate={navigate} />
          </DetailSection>
        {agent && <div className="agent-detail-sections" hidden={!agentView}>
          <ProjectAgentSection projectId={projectId} agent={agent}
            archived={project.visibility === "archived"} onSaved={onAgentSaved} onRefresh={refresh} />
        </div>}
      </DetailLayout>

      {recipient && <MailboxComposer sessionId={recipient.id} expectedAgentId={recipient.agentId} localRecipient={recipient.label}
        localUnavailable={!canWrite || agent?.id !== recipient.agentId
          || !displayedSessions.some(s => s.id === recipient.id && !s.archived_at)}
        onClose={() => setRecipient(null)} onSent={() => { setRecipient(null); showToast("已发信"); }} />}

      {newTaskOpen && (
        <WorkstreamFormModal
          key={projectId}
          initialProjectId={projectId}
          onClose={() => setNewTaskOpen(false)}
          onCreated={() => {
            clearProjectCardsCache();
            clearWorkstreamCardsCache();
            notifyDataChanged([]);
          }}
        />
      )}

      {renaming && (
        <Modal title="重命名项目" onClose={() => setRenaming(false)}>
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
      {!agentView && confirmCleanup && <Modal title="清理失效目录？" onClose={() => { if (!cleanupBusyRef.current) setConfirmCleanup(false); }}>
        <p>清理 {unusedMissingPaths.length} 个缺失且没有会话引用的目录登记？</p>
        <p className="small muted">仅移除 NoEnding 中的登记，不删除磁盘内容，项目本身保留。执行时会重新检查目录及会话引用。</p>
        <DialogActions>
          <button type="button" className="btn" disabled={cleanupBusy} onClick={() => setConfirmCleanup(false)}>取消</button>
          <button type="button" className="btn danger" disabled={cleanupBusy} onClick={() => void cleanup()}>{cleanupBusy ? "清理中…" : "清理"}</button>
        </DialogActions>
      </Modal>}
    </div></DetailPanelProvider>
  );
}
