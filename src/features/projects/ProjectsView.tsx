import { useBoard, byName, byRecent } from "../../hooks/useBoard";
import { boardRows, matchesLinked, useBoardWorkspaces, useLinkedItems, LinkedEntry } from "../workspaces/LinkedItems";
import { useSessionTerminals, liveFilter } from "../sessions/useSessionTerminals";
import BoardLoading from "../../components/BoardLoading";
import BoardToolbar, { boardCount } from "../../components/BoardToolbar";
import { useObjectMatches, ObjectSearchFeedback } from "../search/useObjectMatches";
import { EVT_REMOVED, removedTargets } from "../../app/removedTargets";
import Icon from "../../components/Icon";
import { useViewScroll } from "../../hooks/useViewState";
import { useCallback, useEffect, useMemo, useState } from "react";
import { open } from "@tauri-apps/plugin-dialog";
import "../workstreams/workstreams.css";
import "./projectBoard.css";
import CompactPath from "../../components/CompactPath";
import { api } from "../../api";

import PageHeader from "../../layout/PageHeader";
import AgentBoardSummary, { type AgentBoardDetails } from "../agents/AgentBoardSummary";
import { useResourceRead } from "../../hooks/useResourceRead";
import { ReadFailure } from "../../components/ActionDialog";
import CreateAgentModal from "../agents/CreateAgentModal";
import EmptyState from "../../components/EmptyState";
import { showToast } from "../../components/Toast";
import { timeAgo, useRefreshSignal } from "../../components/common";
import { EVT_SYNCED, type Route } from "../../app/routes";
import NewProjectSessionButton from "../sessions/NewProjectSessionButton";
import ProjectLifecycleActions, { BulkProjectDeleteAction, invalidateProjectLifecycleCaches, ProjectDeleteModal, type LifecycleProject } from "./ProjectLifecycleActions";
import type { ProjectCardData } from "../../types";
import { projectKindLabels, offersNewSession, isProjectAllPathsMissing } from "./projectKind";

/**
 * Projects Board：Projects 是一等浏览页面——物理工作空间，由工作目录自动派生。
 * 数据来自**一次** `list_project_cards` 调用，不再是 1 + N 的 detail 读取。
 * 卡片强调「地方」（路径、可用性、任务 / 会话数、最近活动）；诊断信息（uuid、
 * git_id、内部 identity）属于 Detail。归档状态由用户管理。
 */
import { agentBoardProfilesResource, projectCardsCache, clearProjectCardsCache } from "./projectCardsCache";
export { clearProjectCardsCache };

type BoardProps = {
  navigate: (r: Route) => void;
  scope?: "unarchived" | "archived";
  agentOnly?: boolean;
};

export default function ProjectsView(props: BoardProps) {
  return props.agentOnly ? <AgentsBoard {...props} /> : <ProjectsBoard {...props} />;
}

function AgentsBoard(props: BoardProps) {
  const agents = useResourceRead(agentBoardProfilesResource, "agents");
  const details = useMemo(() => new Map(agents.value?.map(profile => [profile.project_id, {profile}])), [agents.value]);
  return <ProjectsBoard {...props} agentDetails={details} feedback={agents.error && <ReadFailure message={agents.error} retry={agents.retry}/>} />;
}

function ProjectsBoard({ navigate, scope, agentOnly = false, agentDetails, feedback }: BoardProps & {
  feedback?: React.ReactNode;
  agentDetails?: Map<string, AgentBoardDetails>;
}) {
  const archivedMode = scope === "archived";
  const label = agentOnly ? "智能体" : "项目";
  const icon = agentOnly ? "spark" : "project";
  const board = agentOnly ? "agents" : "projects";
  const scopeRoute = (scope: "unarchived" | "archived"): Route => ({ view: "projects", scope, ...(agentOnly && { agentOnly }) });
  const openProject = (id: string, name: string) => navigate({
    view: "project", projectId: id, initialTitle: name,
    ...(agentOnly && { fromAgents: true }),
  });
  const [deleteTarget, setDeleteTarget] = useState<LifecycleProject | null>(null);
  const [deleteBusy, setDeleteBusy] = useState(false);
  const [creatingAgent, setCreatingAgent] = useState(false);
  const [cards, setCards] = useState<ProjectCardData[] | null>(projectCardsCache.cards);
  const [listError, setListError] = useState("");
  const tools = useBoard(board, [byRecent, byName,
    ...(agentOnly ? [] : [{ value: "paths" as const, label: "目录数", desc: true }])], archivedMode ? "archive" : "");
  const { query, viewMode, sort, match } = tools;
  const workspaces = useBoardWorkspaces(archivedMode);
  const filterRunning = agentOnly && !!tools.filters.live && match("workspace", "local");
  const { terminals, loading, failed } = useSessionTerminals(filterRunning);
  // 终端输出也会刷新列表。仅在绑定的会话集合变化时重新查项目归属。
  const liveIds = terminals.flatMap(t => t.live && t.session_id ? [t.session_id] : []).sort().join("\n");
  const [running, setRunning] = useState<Set<string> | null>(null);
  useEffect(() => {
    if (!filterRunning || loading || failed) { setRunning(null); return; }
    if (!liveIds) { setRunning(new Set()); return; }
    let stale = false;
    const ids = new Set(liveIds.split("\n"));
    api.listSessions(undefined, undefined, "all").then(sessions => {
      if (!stale) setRunning(new Set(sessions.flatMap(s => ids.has(s.id) && s.project_id ? [s.project_id] : [])));
    }).catch(() => { if (!stale) { setRunning(null); showToast("无法读取智能体运行状态"); } });
    return () => { stale = true; };
  }, [filterRunning, liveIds, loading, failed, cards]);

  const refresh = useCallback(() => {
    api
      .listProjectCards()
      .then((cs) => {
        const current = cs.filter(p => !removedTargets.projects.has(p.id));
        projectCardsCache.cards = current;
        setCards(current);
        setListError("");
      })
      .catch((e) => {
        setListError(`读取项目失败：${String(e)}`);
      });
  }, []);
  useEffect(() => {
    const remove = () => setCards(rows => rows?.filter(p => !removedTargets.projects.has(p.id)) ?? null);
    window.addEventListener(EVT_REMOVED, remove);
    return () => window.removeEventListener(EVT_REMOVED, remove);
  }, []);
  useEffect(refresh, [refresh]);
  // 单次卡片查询足够便宜，refresh 信号不再需要防抖。
  useRefreshSignal(refresh);

  const [addingProject, setAddingProject] = useState(false);

  const handleAddProject = async () => {
    if (addingProject) return;
    setAddingProject(true);
    try {
      const picked = await open({
        directory: true,
        multiple: false,
        title: "选择项目目录",
      });
      if (!picked) return;
      const pickedPath = Array.isArray(picked) ? picked[0] : picked;
      if (!pickedPath) return;

      const res = await api.addProjectPath(pickedPath);
      clearProjectCardsCache();
      refresh();
      showToast(`已添加到项目「${res.project_name}」`);
    } catch (e) {
      console.error(e);
      showToast(`添加项目失败：${String(e)}`);
    } finally {
      setAddingProject(false);
    }
  };

  const scopedCards = useMemo(() => cards?.filter(c => c.visibility === (archivedMode ? "archived" : "normal")
    && Boolean(c.is_agent) === agentOnly) ?? null, [cards, archivedMode, agentOnly]);
  const matchesProject = useCallback((kind?: string, missing?: number) =>
    match("kind", kind ?? "unknown") && match("health", missing == null ? "unknown" : missing ? "missing" : "ok"), [match]);
  const candidates = useMemo(() => scopedCards?.filter(card => match("workspace", "local")
    && (agentOnly ? match("live", running == null ? "unknown" : running.has(card.id) ? "yes" : "no")
      : matchesProject(card.kind, card.missing_path_count))) ?? null, [scopedCards, agentOnly, match, running, matchesProject]);
  const remote = useLinkedItems(agentOnly ? "agent" : "project");
  const directory = archivedMode ? [] : remote.filter(item => agentOnly || !item.isAgent);
  const linked = directory.filter(item => match("workspace", item.route.origin) && matchesLinked(item, query)
    && (agentOnly ? match("live", item.live ? "yes" : "no")
      : matchesProject(item.project?.kind, item.project?.missing_path_count)));
  const candidateIds = useMemo(() => candidates?.map(item => item.id) ?? [], [candidates]);
  const search = useObjectMatches("project", query, cards, candidateIds);
  const list = useMemo(() => {
    if (!candidates || search.pending || search.error) return null;
    return candidates.filter(c => !search.ids || search.ids.has(c.id));
  }, [candidates, search]);
  const rows = boardRows(list, linked, sort);
  if (tools.reverse) rows.reverse();

  const handleDeleteTarget = async (p: LifecycleProject) => {
    if (deleteBusy) return;
    setDeleteBusy(true);
    try {
      const result = agentOnly
        ? await api.deleteProjectPermanently(p.id, scopeRoute("archived"))
        : await api.deleteProjectPermanently(p.id);
      setDeleteTarget(null);
      invalidateProjectLifecycleCaches();
      refresh();
      window.dispatchEvent(new Event(EVT_SYNCED));
      showToast(result.warnings.length ? result.warnings.join("。") : "项目已永久删除");
    } catch (e) {
      showToast(`操作失败：${String(e)}`);
    } finally {
      setDeleteBusy(false);
    }
  };

  const total = (scopedCards?.length ?? 0) + directory.length;
  const scrollRef = useViewScroll(`${board}.scroll`, scopedCards !== null);

  return (
    <div className="main board-page">
      <PageHeader
        title={label} count={boardCount(list ? rows.length : undefined, total, tools.active)} icon={<Icon name={icon} />}
        navigation={<div className="settings-seg icon-seg archive-scope" role="group" aria-label={`${label}列表范围`}>
              <button className={archivedMode ? "" : "on"} aria-pressed={!archivedMode} aria-label="未归档" title="未归档"
                onClick={() => navigate(scopeRoute("unarchived"))}><Icon name={icon} /></button>
              <button className={archivedMode ? "on" : ""} aria-pressed={archivedMode} aria-label="已归档" title="已归档"
                onClick={() => navigate(scopeRoute("archived"))}><Icon name="archive" /></button>
            </div>}
        actions={<>
            {archivedMode ? (
              <BulkProjectDeleteAction projects={scopedCards ?? []} label={agentOnly ? "智能体项目" : "项目"}
                replacement={agentOnly ? scopeRoute("archived") : undefined} />
            ) : agentOnly ? (
              <button className="btn ghost icon-button" aria-label="新建智能体" title="新建智能体" onClick={() => setCreatingAgent(true)}>
                <Icon name="plus" />
              </button>
            ) : (
              <button className="btn ghost icon-button" disabled={addingProject} aria-label="新增项目" title="新增项目" onClick={handleAddProject}>
                <Icon name="plus" />
              </button>
            )}
          </>
        }
      />

      <div className="board-scroll" ref={scrollRef}>
        <BoardToolbar board={tools} searchLabel={`搜索${label}`} placeholder={`搜索名称、${agentOnly ? "档案目录" : "工作目录"}或 ID`}
          workspaces={workspaces} groups={agentOnly ? [liveFilter] : [
            { key: "kind", label: "项目类型", options: Object.entries(projectKindLabels).map(([value, label]) => ({ value, label })) },
            { key: "health", label: "目录状态", options: [{ value: "ok", label: "正常" }, { value: "missing", label: "有目录缺失" }] },
          ]}/>

        {filterRunning && failed && <p role="alert">无法读取本机终端状态</p>}
        {feedback}
        <ObjectSearchFeedback search={search} />
        <BoardLoading loading={cards === null && !listError} viewMode={viewMode} />
        {listError !== "" && (
          <div className="card hairline" style={{ padding: 14 }}>
            <div className="small" style={{ color: "var(--danger)" }}>{listError}</div>
            <button className="btn small" style={{ marginTop: 8 }} onClick={refresh}>重试</button>
          </div>
        )}
        {list !== null && list.length + linked.length === 0 && total > 0 && (
          <EmptyState
            title={`没有匹配的${label}`}
            hint="换个关键词，或清除筛选条件。"
          />
        )}
        {scopedCards !== null && total === 0 && (
          <EmptyState
            title={archivedMode ? `没有已归档${label}` : `还没有${label}`}
            hint={archivedMode ? `归档的${label}会显示在这里。` : agentOnly ? undefined : "添加目录、打开会话或给任务添加工作路径后，项目会出现在这里。"}
          />
        )}

        {viewMode === "cards" ? (
          <div className="ws-grid board-grid">
            {rows.map(c => "route" in c ? <LinkedEntry key={c.ref_id} item={c} mode={viewMode} navigate={navigate} /> : (
              <ProjectCard
                key={c.id}
                card={c}
                agentOnly={agentOnly}
                agentDetail={agentDetails?.get(c.id)}
                navigate={navigate}
                onOpen={() => openProject(c.id, c.name)}
                onChanged={refresh}
                onRequestDelete={setDeleteTarget}
              />
            ))}
          </div>
        ) : (
          <div className="project-list">
            {rows.map(c => "route" in c ? <LinkedEntry key={c.ref_id} item={c} mode={viewMode} navigate={navigate} /> : (
              <article className="project-list-row" key={`list-${c.id}`}>
                <button
                  type="button"
                  className="project-open project-entry"
                  onClick={() => openProject(c.id, c.name)}
                >
                  <div className="project-list-title" title={c.name}>
                    <Icon name={c.is_agent ? "spark" : "project"} />
                    <span>{c.name}</span>
                    {!agentOnly && c.missing_path_count > 0 && isProjectAllPathsMissing(c) && (
                      <span className="badge warn">全部目录缺失</span>
                    )}
                  </div>
                  {!agentOnly && <ProjectPath card={c} list />}
                  <div className="project-list-meta">
                    {!agentOnly && <><span>{c.path_count} 目录</span><span>{c.workstream_count} 任务</span></>}
                    {agentOnly && <AgentBoardSummary details={agentDetails?.get(c.id)} />}
                    <span>{c.session_count} 会话</span>
                    <span className="muted" title={c.last_activity_at ?? c.updated_at}>{timeAgo(c.last_activity_at ?? c.updated_at)}</span>
                  </div>
                </button>
                <div className="project-list-actions">
                  <ProjectLifecycleActions project={c} onChanged={refresh} onRequestDelete={setDeleteTarget} />
                  {c.visibility !== "archived" && offersNewSession(c) && (
                    <NewProjectSessionButton projectId={c.id} navigate={navigate} preferArchive={agentOnly} />
                  )}
                </div>
              </article>
            ))}
          </div>
        )}
      </div>
      {deleteTarget && (
        <ProjectDeleteModal
          names={[deleteTarget.name]}
          removesAgentDirectories={deleteTarget.is_agent}
          busy={deleteBusy}
          onClose={() => { if (!deleteBusy) setDeleteTarget(null); }}
          onConfirm={() => void handleDeleteTarget(deleteTarget)}
        />
      )}
      {creatingAgent && !archivedMode && <CreateAgentModal open onClose={() => setCreatingAgent(false)}
        onCreated={(id, name) => {
          setCreatingAgent(false);
          clearProjectCardsCache();
          refresh();
          openProject(id, name);
        }} />}

    </div>
  );
}

function ProjectPath({ card, list }: { card: ProjectCardData; list?: boolean }) {
  const path = card.representative_paths[0];
  if (!path) return null;
  return <span className="project-list-path project-location" title={path}>
    <Icon name="folder" />
    <CompactPath path={path} />
    {list && card.path_count > 1 && <span className="muted">另有 {card.path_count - 1} 个目录</span>}
  </span>;
}

/** 信息密度受控的卡片：名字、可用性、计数、最近活动。 */
function ProjectCard({ card, agentOnly, agentDetail, navigate, onOpen, onChanged, onRequestDelete }: {
  card: ProjectCardData;
  agentOnly: boolean;
  agentDetail?: AgentBoardDetails;
  onChanged: () => void;
  navigate: (r: Route) => void;
  onOpen: () => void;
  onRequestDelete?: (p: LifecycleProject) => void;
}) {
  return (
    <article
      className="ws-card full project-card"
      onClick={(event) => {
        if (event.target instanceof Element && !event.target.closest("button, a")) onOpen();
      }}
    >
      <div className="ws-card-head">
        <button type="button" className="ws-card-title board-card-open project-heading" title={card.name}
          aria-label={card.name} onClick={onOpen}>
          <Icon name={card.is_agent ? "spark" : "project"} />
          <span className="truncate">{card.name}</span>
        </button>
        {!agentOnly && card.missing_path_count > 0 && isProjectAllPathsMissing(card) && (
          <div className="ws-card-side">
            <span className="badge warn">全部目录缺失</span>
          </div>
        )}
      </div>

      <div className="ws-card-body">
        {!agentOnly && <ProjectPath card={card} />}
        <div className="project-summary">
          <div className="board-stats">
            {!agentOnly && <>
              <span title="工作目录">{card.path_count}<span>目录</span></span>
              <span title="与本项目有工作路径关联的任务">{card.workstream_count}<span>任务</span></span>
            </>}
            <span>{agentOnly && <Icon name="chat" />}{card.session_count}<span>会话</span></span>
          </div>
          {agentOnly && <AgentBoardSummary details={agentDetail} />}
        </div>
      </div>
      <div className="ws-card-meta">
        <span className="muted small" title={card.last_activity_at ?? card.updated_at}>{timeAgo(card.last_activity_at ?? card.updated_at)}</span>
        <div className="ws-card-actions" onClick={(e) => e.stopPropagation()}>
          <ProjectLifecycleActions project={card} onChanged={onChanged} onRequestDelete={onRequestDelete} />
          {card.visibility !== "archived" && offersNewSession(card) && (
            <NewProjectSessionButton projectId={card.id} navigate={navigate} preferArchive={agentOnly} />
          )}
        </div>
      </div>
    </article>
  );
}
