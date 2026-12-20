import { useRepositoryGroups } from "../workspaces/repositories";
import "./repositoryGroups.css";
import { boardRows, matchesLinked, useLinkedItems, LinkedEntry } from "../workspaces/LinkedItems";
import BoardLoading from "../../components/BoardLoading";
import BoardToolbar from "../../components/BoardToolbar";
import { useObjectMatches, ObjectSearchFeedback } from "../search/useObjectMatches";
import { EVT_REMOVED, removedTargets } from "../../app/removedTargets";
import Icon from "../../components/Icon";
import CustomSelect from "../../components/CustomSelect";
import { useViewState, useViewScroll, useViewPreference, preferenceValues } from "../../hooks/useViewState";
import { useCallback, useEffect, useMemo, useState } from "react";
import { open } from "@tauri-apps/plugin-dialog";
import "../workstreams/workstreams.css";
import { api } from "../../api";

import PageHeader from "../../layout/PageHeader";
import AgentBoardSummary, { type AgentBoardDetails } from "../agents/AgentBoardSummary";
import { positionLabel } from "../teams/positionRules";
import { teamCatalogResource } from "../teams/teamResources";
import { useResourceRead } from "../../hooks/useResourceRead";
import { ReadFailure } from "../../components/ActionDialog";
import CreateAgentModal from "../agents/CreateAgentModal";
import EmptyState from "../../components/EmptyState";
import { showToast } from "../../components/Toast";
import { timeAgo, useRefreshSignal } from "../../components/common";
import { EVT_SYNCED, type Route } from "../../app/routes";
import NewProjectSessionButton from "../sessions/NewProjectSessionButton";
import ProjectLifecycleActions, { BulkProjectDeleteAction, invalidateProjectLifecycleCaches, ProjectDeleteModal, type LifecycleProject } from "./ProjectLifecycleActions";
import type { ProjectCardData, ProjectKind } from "../../types";
import { projectKindLabels, offersNewSession, isProjectAllPathsMissing } from "./projectKind";

/**
 * Projects Board：Projects 是一等浏览页面——物理工作空间，由工作目录自动派生。
 * 数据来自**一次** `list_project_cards` 调用，不再是 1 + N 的 detail 读取。
 * 卡片强调「地方」（路径、可用性、任务 / 会话数、最近活动）；诊断信息（uuid、
 * git_id、内部 identity）属于 Detail。归档状态由用户管理。
 */
type FilterKey = "all" | "ok" | "missing";
type ProjectKindFilter = "all" | ProjectKind;
type SortKey = "recent" | "name" | "paths";

const FILTERS: Record<FilterKey, (c: ProjectCardData) => boolean> = {
  all: () => true,
  // 正常 = 所有 WorkspacePath exists=true
  ok: (c) => c.missing_path_count === 0,
  // 有目录缺失 = 至少一个 WorkspacePath exists=false
  missing: (c) => c.missing_path_count > 0,
};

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
  const teams = useResourceRead(teamCatalogResource, "catalog");
  const agents = useResourceRead(agentBoardProfilesResource, "agents");
  const [choice, setChoice] = useViewPreference("agents.team", "all", (value): value is string => typeof value === "string");
  const retry = () => { teams.retry(); agents.retry(); };
  useRefreshSignal(retry);
  const options = [
    { value: "all", label: "全部团队" },
    { value: "none", label: "未加入团队", disabled: Boolean(teams.value?.unreadable_teams.length) },
    ...(teams.value?.teams ?? []).map(team => ({ value: team.id, label: team.name })),
  ];
  const selected = teams.value && !options.some(option => option.value === choice && !option.disabled) ? "all" : choice;
  const details = useMemo(() => {
    const byAgent = new Map<string, AgentBoardDetails>();
    const byProject = new Map<string, AgentBoardDetails>();
    for (const profile of agents.value ?? []) {
      const detail = { profile, teams: [] };
      byAgent.set(profile.id, detail);
      byProject.set(profile.project_id, detail);
    }
    for (const team of teams.value?.teams ?? []) {
      const positions = new Map<string, string[]>(team.member_ids.map(id => [id, []]));
      for (const position of team.positions) {
        for (const member of position.members) {
          const names = positions.get(member);
          if (names) names.push(positionLabel(position, team));
        }
      }
      for (const [member, names] of positions) {
        byAgent.get(member)?.teams.push({ id: team.id, label: [team.name, ...names].join(" · ") });
      }
    }
    return byProject;
  }, [agents.value, teams.value]);
  const projectIds = useMemo(() => {
    if (selected === "all") return undefined;
    if (!teams.value || !agents.value) return null;
    return new Set([...details].filter(([, detail]) => selected === "none"
      ? detail.teams.length === 0 : detail.teams.some(team => team.id === selected)).map(([id]) => id));
  }, [selected, teams.value, agents.value, details]);
  return <ProjectsBoard {...props} agentDetails={details} teamProjects={projectIds} clearTeam={() => setChoice("all")}
    teamControl={<div className="ws-control">
      <span className="muted small">所属团队</span>
      <CustomSelect ariaLabel="所属团队" value={selected} options={options} onChange={setChoice}
        placeholder="正在读取…" disabled={!teams.value || !agents.value} />
    </div>}
    teamFeedback={<>
      {projectIds === null && !teams.error && !agents.error && <p className="small muted" role="status">正在读取团队成员…</p>}
      {(teams.error || agents.error) && <ReadFailure message={`读取智能体档案或团队失败。${teams.error || agents.error}`}
        retry={retry} />}
      {!!teams.value?.unreadable_teams.length && <p className="muted small">部分团队无法读取，暂时无法筛选未加入团队的智能体。</p>}
    </>} />;
}

function ProjectsBoard({ navigate, scope, agentOnly = false, agentDetails, teamProjects, teamControl, teamFeedback, clearTeam }: BoardProps & {
  agentDetails?: Map<string, AgentBoardDetails>;
  teamProjects?: Set<string> | null;
  teamControl?: React.ReactNode;
  teamFeedback?: React.ReactNode;
  clearTeam?: () => void;
}) {
  const archivedMode = scope === "archived";
  const label = agentOnly ? "智能体" : "项目";
  const icon = agentOnly ? "spark" : "project";
  const board = agentOnly ? "agents" : "projects";
  const scopeRoute = (scope: "unarchived" | "archived"): Route => ({ view: "projects", scope, ...(agentOnly && { agentOnly }) });
  const openProject = (id: string, name: string) => navigate({
    view: "project", projectId: id, initialTitle: name,
    ...(agentOnly && { entry: "agent", fromAgents: true }),
  });
  const [deleteTarget, setDeleteTarget] = useState<LifecycleProject | null>(null);
  const [deleteBusy, setDeleteBusy] = useState(false);
  const [creatingAgent, setCreatingAgent] = useState(false);
  const [cards, setCards] = useState<ProjectCardData[] | null>(projectCardsCache.cards);
  const [listError, setListError] = useState("");
  const [query, setQuery] = useViewState(`${board}.query`, "");
  const [filter, setFilter] = useViewPreference<FilterKey>("projects.filter", "all", preferenceValues("all", "ok", "missing"));
  const [kindFilter, setKindFilter] = useViewPreference<ProjectKindFilter>("projects.kindFilter", "all", preferenceValues("all", "git", "single_directory", "directory_group"));
  const hasFilters = Boolean(query) || (agentOnly ? teamProjects !== undefined : filter !== "all" || kindFilter !== "all");
  const [sort, setSort] = useViewPreference<SortKey>(`${board}.sort`, "recent", agentOnly ? preferenceValues("recent", "name") : preferenceValues("recent", "name", "paths"));
  const [viewMode, setViewMode] = useViewPreference<"cards" | "list">(`${board}.viewMode`, "cards", preferenceValues("cards", "list"));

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
    && (!agentOnly || c.is_agent)) ?? null, [cards, archivedMode, agentOnly]);
  const candidates = useMemo(() => {
    if (!scopedCards || teamProjects === null) return null;
    if (agentOnly) return teamProjects ? scopedCards.filter(card => teamProjects.has(card.id)) : scopedCards;
    return scopedCards.filter(card => FILTERS[filter](card) && (kindFilter === "all" || card.kind === kindFilter));
  }, [scopedCards, agentOnly, teamProjects, filter, kindFilter]);
  const repositories = useRepositoryGroups(!archivedMode && !agentOnly, cards ?? []);
  const directory = useLinkedItems(agentOnly ? "agent" : "project");
  const linked = archivedMode || (agentOnly && teamProjects !== undefined) ? [] : directory.filter(item => {
    if (!agentOnly) {
      if (kindFilter !== "all" && item.project?.kind !== kindFilter) return false;
      const missing = item.project?.missing_path_count;
      if (filter !== "all" && (missing === undefined || (filter === "ok") !== (missing === 0))) return false;
    }
    return matchesLinked(item, query, repositories);
  });
  const candidateIds = useMemo(() => candidates?.map(item => item.id) ?? [], [candidates]);
  const search = useObjectMatches("project", query, cards, candidateIds);
  const list = useMemo(() => {
    if (!candidates || search.pending || search.error) return null;
    const term = query.trim().toLocaleLowerCase();
    return candidates
      .filter(c => !search.ids || search.ids.has(c.id) || repositories.aliases(c.id).toLocaleLowerCase().includes(term) || agentDetails?.get(c.id)?.profile.specialty?.toLocaleLowerCase().includes(term));
  }, [candidates, search, query, agentDetails, repositories]);
  const rows = boardRows(list, linked, sort);
  // Keep the board sort position of the first matching row. The separate
  // buttons inside each group retain their own device and lifecycle actions.
  function renderGroups(render: (row: typeof rows[number]) => React.ReactNode) {
    const groups = new Map<string, typeof rows>();
    for (const row of rows) {
      const key = repositories.key("route" in row ? row.ref_id : row.id);
      const members = groups.get(key) ?? [];
      members.push(row);
      groups.set(key, members);
    }
    return [...groups].map(([key, members]) => members.length === 1 ? render(members[0]) : (
      <section className={`repository-group repository-group-${viewMode}`} key={key}
        aria-label={repositories.index.get(key)?.name + " · 同一仓库"}>
        {members.map(render)}
      </section>
    ));
  }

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

  const scrollRef = useViewScroll(`${board}.scroll`, scopedCards !== null);

  return (
    <div className="main board-page">
      <PageHeader
        title={label} icon={<Icon name={icon} />}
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
        <BoardToolbar searchLabel={`搜索${label}`} placeholder={`搜索名称、${agentOnly ? "专长、档案目录" : "工作目录"}或 ID…`} query={query} onQueryChange={setQuery}>
        <div className="toolbar ws-controls">
          <div className="ws-controls-group">
            {agentOnly ? teamControl : <>
              <div className="ws-control">
                <span className="muted small">筛选</span>
                <CustomSelect
                  value={filter}
                  onChange={(val) => setFilter(val as FilterKey)}
                  ariaLabel="筛选"
                  options={[
                    { value: "all", label: "全部" },
                    { value: "ok", label: "正常" },
                    { value: "missing", label: "有目录缺失" },
                  ]}
                />
              </div>
              <div className="ws-control">
                <span className="muted small">项目类型</span>
                <CustomSelect
                  value={kindFilter}
                  onChange={(val) => setKindFilter(val as ProjectKindFilter)}
                  ariaLabel="项目类型"
                  options={[
                    { value: "all", label: "全部类型" },
                    ...Object.entries(projectKindLabels).map(([kind, label]) => ({
                      value: kind,
                      label,
                    })),
                  ]}
                />
              </div>
            </>}
            <div className="ws-control">
              <span className="muted small">排序</span>
              <CustomSelect
                value={sort}
                onChange={(val) => setSort(val as SortKey)}
                ariaLabel="排序"
                options={[
                  { value: "recent", label: "最近活动" },
                  { value: "name", label: "名称" },
                  ...(!agentOnly ? [{ value: "paths", label: "目录数" }] : []),
                ]}
              />
            </div>
            {hasFilters && (
              <button
                className={agentOnly ? "btn small ghost icon-button" : "btn small ghost"} aria-label="清除筛选" title="清除筛选"
                onClick={() => {
                  setQuery("");
                  if (agentOnly) clearTeam?.();
                  else { setFilter("all"); setKindFilter("all"); }
                }}
              >
                {agentOnly ? <Icon name="close" /> : "清除筛选"}
              </button>
            )}
          </div>

          <div className="ws-controls-meta">
            {list !== null && (
              <span className="muted small">
                {hasFilters
                  ? `显示 ${list.length + linked.length} / 共 ${(scopedCards?.length ?? 0) + (archivedMode ? 0 : directory.length)} 项`
                  : `共 ${list.length + linked.length} 项`}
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

        {teamFeedback}
        <ObjectSearchFeedback search={search} />
        <BoardLoading loading={cards === null && !listError} viewMode={viewMode} />
        {listError !== "" && (
          <div className="card hairline" style={{ padding: 14 }}>
            <div className="small" style={{ color: "var(--danger)" }}>{listError}</div>
            <button className="btn small" style={{ marginTop: 8 }} onClick={refresh}>重试</button>
          </div>
        )}
        {list !== null && list.length + linked.length === 0 && !!scopedCards?.length && (
          <EmptyState
            title={`没有匹配的${label}`}
            hint="换个关键词，或把筛选切回「全部」。"
          />
        )}
        {scopedCards?.length === 0 && !linked.length && (
          <EmptyState
            title={archivedMode ? `没有已归档${label}` : `还没有${label}`}
            hint={archivedMode ? `归档的${label}会显示在这里。` : agentOnly ? undefined : "添加目录、打开会话或给任务添加工作路径后，项目会出现在这里。"}
          />
        )}

        {viewMode === "cards" ? (
          <div className="ws-grid board-grid">
            {renderGroups(c => "route" in c ? <LinkedEntry key={c.ref_id} item={c} mode={viewMode} navigate={navigate} /> : (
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
            {renderGroups(c => "route" in c ? <LinkedEntry key={c.ref_id} item={c} mode={viewMode} navigate={navigate} /> : (
              <article className="project-list-row" key={`list-${c.id}`}>
                <button
                  type="button"
                  className="project-open"
                  onClick={() => openProject(c.id, c.name)}
                >
                  <div className="project-list-title" title={c.name}>
                    <Icon name={c.is_agent ? "spark" : "project"} />
                    <span>{c.name}</span>
                    {!agentOnly && c.is_agent && <span className="badge accent">智能体</span>}
                    {!agentOnly && c.missing_path_count > 0 && isProjectAllPathsMissing(c) && (
                      <span className="badge warn">全部目录缺失</span>
                    )}
                  </div>
                  {agentOnly && <AgentBoardSummary details={agentDetails?.get(c.id)} />}
                  <div className="project-list-meta">
                    {!agentOnly && <><span>{c.path_count} 目录</span><span>{c.workstream_count} 任务</span></>}
                    <span>{c.session_count} 会话</span>
                    <span title={c.last_activity_at ?? c.updated_at ?? undefined}>{timeAgo(c.last_activity_at ?? c.updated_at)}</span>
                  </div>
                  {!agentOnly && c.representative_paths.length > 0 && (
                    <div className="project-list-path mono" title={c.representative_paths[0]}>
                      <Icon name="folder" />
                      <span>{c.representative_paths[0]}</span>
                      {c.path_count > 1 && (
                        <span className="muted" style={{ marginLeft: 6 }}>
                          另有 {c.path_count - 1} 个目录
                        </span>
                      )}
                    </div>
                  )}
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
        <button type="button" className="ws-card-title board-card-open" title={card.name}
          aria-label={card.name} onClick={onOpen}>
          <Icon name={card.is_agent ? "spark" : "project"} />
          <span className="truncate">{card.name}</span>
          {!agentOnly && card.is_agent && <span className="badge accent">智能体</span>}
        </button>
        {!agentOnly && card.missing_path_count > 0 && isProjectAllPathsMissing(card) && (
          <div className="ws-card-side">
            <span className="badge warn">全部目录缺失</span>
          </div>
        )}
      </div>

      <div className="ws-card-body">
        {agentOnly ? <AgentBoardSummary details={agentDetail} /> : <div className="board-stats">
          <span title="工作目录"><Icon name="folder" />{card.path_count}<span>目录</span></span>
          <span title="与本项目有工作路径关联的任务"><Icon name="tasks" />{card.workstream_count}<span>任务</span></span>
          <span title="会话"><Icon name="chat" />{card.session_count}<span>会话</span></span>
        </div>}
      </div>
      <div className="ws-card-meta">
        <span className="muted small">{agentOnly && `${card.session_count} 会话 · `}{timeAgo(card.last_activity_at ?? card.updated_at)}</span>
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
