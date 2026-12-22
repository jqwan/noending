import { projectLabel } from "./taskPeers";
import TaskProgress from "./TaskProgress";
import { attention, taskOwnerKey } from "../../taskLabels";
import { DeviceMark } from "../workspaces/linked";
import { boardRows, matchesLinked, useLinkedItems, LinkedEntry } from "../workspaces/LinkedItems";
import BoardLoading from "../../components/BoardLoading";
import BoardToolbar from "../../components/BoardToolbar";
import DialogActions from "../../components/DialogActions";
import { useObjectMatches, ObjectSearchFeedback } from "../search/useObjectMatches";
import { useViewState, useViewScroll, useViewPreference, preferenceValues } from "../../hooks/useViewState";
import { useEffect, useMemo, useState } from "react";
import "./workstreams.css";
import { api } from "../../api";

import PageHeader from "../../layout/PageHeader";
import EmptyState from "../../components/EmptyState";
import Icon from "../../components/Icon";
import CustomSelect from "../../components/CustomSelect";
import { Modal, timeAgo } from "../../components/common";
import { showToast } from "../../components/Toast";
import { options, taskStatus } from "./taskSpace";
import WorkstreamCard, { cardSummaryLine, TaskStats } from "./WorkstreamCard";
import WorkstreamFormModal from "./WorkstreamFormModal";
import { useWorkstreamCards } from "./useWorkstreamCards";
import { type WorkstreamCardData } from "../../types";
import type { Route, ViewAction, WorkstreamScope } from "../../app/routes";

type SortKey = "recent" | "created" | "name";

/** Workstreams = Organize：浏览、搜索、排序、整理（整体设计）。 */
type BoardProps = {
  navigate: (r: Route) => void;
  action?: ViewAction;
  scope?: WorkstreamScope;
  actionSeq: number;
};

export default function WorkstreamsView({ navigate, action, scope, actionSeq }: BoardProps) {
  const { cards, refresh, loadError } = useWorkstreamCards();
  const [onlyAttention, setOnlyAttention] = useViewState("tasks.attention", false);
  const [query, setQuery] = useViewState("workstreams.query", "");
  const [sort, setSort] = useViewPreference<SortKey>("workstreams.sort", "recent", preferenceValues("recent", "created", "name"));
  const [owner,setOwner] = useViewState("tasks.owner","all");
  const [status, setStatus] = useViewState("workstreams.status", "all");
  const [projectId, setProjectId] = useViewState("workstreams.projectId", "all");
  const [viewMode, setViewMode] = useViewPreference<"cards" | "list">("workstreams.viewMode", "cards", preferenceValues("cards", "list"));
  const [creatingWs, setCreatingWs] = useState(false);
  const archivedMode = scope === "archived";
  const [bulkPurgeOpen, setBulkPurgeOpen] = useState(false);
  const [bulkPurgeBusy, setBulkPurgeBusy] = useState(false);
  const [taskActionId, setTaskActionId] = useState<string | null>(null);
  const [purgeTarget, setPurgeTarget] = useState<WorkstreamCardData | null>(null);

  // 页面动作随 Route 到达（palette → New Workstream）：actionSeq 让「已在 Workstreams 页」
  // 的重复命令同样触发。
  useEffect(() => {
    if (action === "new") setCreatingWs(true);
  }, [action, actionSeq]);

  const remoteProjects = useLinkedItems("project");
  const projectOptions = useMemo(() => {
    const projects = new Map<string, { name: string; workspace?: string; origin?: string }>();
    for (const card of cards ?? []) {
      for (const project of card.projects) projects.set(project.id, projectLabel(project));
    }
    if (!archivedMode) for (const p of remoteProjects) {
      projects.set(p.ref_id, { name: p.title, workspace: p.name, origin: p.route.origin });
    }
    return [...projects.entries()].sort((a, b) => a[1].name.localeCompare(b[1].name, "zh-Hans"))
      .map(([value, { name, workspace, origin }]) => ({
        value, label: name, icon: workspace ? <DeviceMark name={workspace} origin={origin} /> : "project",
      }));
  }, [cards, archivedMode, remoteProjects]);
  const selectedIcon = projectOptions.find(p => p.value === projectId)?.icon;

  const directory = useLinkedItems("workstream");
  const owners = new Map<string,string>();
  for (const task of cards ?? []) {
    const key = taskOwnerKey(task);
    if (key) owners.set(key, task.owner_name || key);
  }
  for (const item of directory) {
    const key = taskOwnerKey(item.task);
    if (key) owners.set(JSON.stringify([item.route.origin,key]), (item.task?.owner_name || key)+" · "+item.name);
  }
  const filtersActive = (!archivedMode && onlyAttention) || owner !== "all" ||
    query.trim() !== "" || status !== "all" || projectId !== "all";

  const candidates = useMemo(() => cards?.filter((c) => archivedMode ? c.visibility === "archived" : c.visibility === "normal")
      .filter(c => (owner==="all" || owner===(taskOwnerKey(c) || "none")) && (status==="blocked" || status==="review" ? !!c.counts?.[status] : status==="all" || c.status===status))
      .filter((c) => projectId === "all" || (projectId === "none" ? c.projects.length === 0 : c.projects.some((p) => p.id === projectId))) ?? null, [cards, projectId, archivedMode, status, owner]);
  const linked = archivedMode ? [] : directory.filter(item =>
    (projectId === "all" || (projectId === "none" ? item.projects?.length === 0 : item.projects?.includes(projectId))) &&
    (owner==="all" || owner===(taskOwnerKey(item.task) ? JSON.stringify([item.route.origin,taskOwnerKey(item.task)]) : "none")) &&
    (status==="blocked" || status==="review" ? !!item.task?.counts?.[status] : status === "all" || item.status === status) && matchesLinked(item, query));
  const candidateIds = useMemo(() => candidates?.map(item => item.id) ?? [], [candidates]);
  const search = useObjectMatches("workstream", query, cards, candidateIds);
  const list = useMemo(() => {
    if (!candidates || search.pending || search.error) return null;
    return candidates
      .filter((c) => !search.ids || search.ids.has(c.id));
  }, [candidates, search]);
  const allRows = boardRows(list, linked, sort);
  const focused = allRows.filter(row => attention("route" in row ? row.task?.counts : row.counts).length > 0);
  const rows = onlyAttention && !archivedMode ? focused : allRows;

  const archivedTasks = cards?.filter((c) => c.visibility === "archived") ?? [];

  const archiveTask = async (task: WorkstreamCardData) => {
    if (taskActionId) return;
    setTaskActionId(task.id);
    try {
      await api.taskWrite("task_update",{task_id:task.id,version:task.version,visibility:"archived"},crypto.randomUUID());
      showToast(`已归档「${task.title}」`);
      refresh();
    } catch (e) { showToast(`归档失败：${String(e)}`); }
    finally { setTaskActionId(null); }
  };

  const bulkPurge = async () => {
    if (!archivedMode || archivedTasks.length === 0 || bulkPurgeBusy) return;
    const targets = [...archivedTasks];
    let deleted = 0;
    let failed = 0;
    setBulkPurgeBusy(true);
    for (const task of targets) {
      try {
        await api.deleteWorkstreamPermanently(task.id);
        deleted += 1;
      } catch (e) {
        failed += 1;
        console.error(`永久删除任务失败：${task.id}`, e);
      }
    }
    setBulkPurgeBusy(false);
    setBulkPurgeOpen(false);
    refresh();
    showToast(
      failed === 0
        ? `已永久删除 ${deleted} 个任务`
        : `已永久删除 ${deleted} 个任务，${failed} 个仍保留在已归档`,
    );
  };

  const restoreTask = async (task: WorkstreamCardData) => {
    if (taskActionId) return;
    setTaskActionId(task.id);
    try {
      await api.taskWrite("task_update",{task_id:task.id,version:task.version,visibility:"normal"},crypto.randomUUID());
      showToast(`已恢复「${task.title}」`);
      refresh();
    } catch (e) {
      showToast(`恢复任务失败：${String(e)}`);
    } finally {
      setTaskActionId(null);
    }
  };

  const purgeTask = async () => {
    if (!purgeTarget || taskActionId) return;
    const task = purgeTarget;
    setTaskActionId(task.id);
    try {
      await api.deleteWorkstreamPermanently(task.id);
      setPurgeTarget(null);
      showToast(`已永久删除「${task.title}」`);
      refresh();
    } catch (e) {
      showToast(`永久删除任务失败：${String(e)}`);
    } finally {
      setTaskActionId(null);
    }
  };

  const clearFilters = () => {
    setOnlyAttention(false);
    setQuery("");
    setProjectId("all");
    setOwner("all");
    setStatus("all");
  };

  const scrollRef = useViewScroll("workstreams.scroll", cards !== null);

  return (
    <div className="main board-page">
      <PageHeader
        title="任务" icon={<Icon name="tasks" />}
        navigation={<div className="settings-seg icon-seg archive-scope" role="group" aria-label="任务列表范围">
          <button type="button" className={archivedMode ? "" : "on"} aria-pressed={!archivedMode} aria-label="未归档" title="未归档"
            onClick={() => navigate({ view: "workstreams", scope: "unarchived" })}><Icon name="tasks" /></button>
          <button type="button" className={archivedMode ? "on" : ""} aria-pressed={archivedMode} aria-label="已归档" title="已归档"
            onClick={() => navigate({ view: "workstreams", scope: "archived" })}><Icon name="archive" /></button>
        </div>}
        actions={<>
            {archivedMode ? (
              <button
                className="btn ghost icon-button danger"
                aria-label="删除全部"
                title="删除全部已归档任务"
                disabled={archivedTasks.length === 0 || bulkPurgeBusy || Boolean(taskActionId)}
                onClick={() => setBulkPurgeOpen(true)}
              >
                <Icon name="trash" />
              </button>
            ) : (
              <button
                className="btn ghost icon-button"
                aria-label="新建任务"
                title="新建任务"
                onClick={() => setCreatingWs(true)}
              >
                <Icon name="plus" />
              </button>
            )}
          </>
        }
      />

      <div className="board-scroll" ref={scrollRef}>
          <BoardToolbar searchLabel="搜索任务" placeholder="搜索标题、描述或任务 ID…" query={query} onQueryChange={setQuery}>
          <div className="toolbar ws-controls">
            <div className="ws-controls-group">
              {!archivedMode && <div className="settings-seg task-attention" role="group" aria-label="任务关注范围">
                <button className={!onlyAttention ? "on" : ""} aria-pressed={!onlyAttention} onClick={() => setOnlyAttention(false)}>全部</button>
                <button className={onlyAttention ? "on" : ""} aria-pressed={onlyAttention} onClick={() => setOnlyAttention(true)}>
                  需关注{list && " " + focused.length}
                </button>
              </div>}
              <div className="ws-control">
                <span className="muted small">项目</span>
                <CustomSelect
                  value={projectId}
                  onChange={(val) => setProjectId(val)}
                  prefix={selectedIcon !== "project" && selectedIcon}
                  ariaLabel="全部项目"
                  options={[
                    { value: "all", label: "全部项目" },
                    ...projectOptions,
                    { value: "none", label: "无项目" },
                  ]}
                />
              </div>
              <div className="ws-control">
                <span className="muted small">状态</span>
                <CustomSelect value={status} onChange={setStatus} ariaLabel="筛选状态"
                  options={[{ value: "all", label: "全部状态" }, ...options(taskStatus),{value:"blocked",label:"受阻"},{value:"review",label:"待验收"}]} />
              </div>
              <div className="ws-control">
                <span className="muted small">负责人</span>
                <CustomSelect value={owner} onChange={setOwner} ariaLabel="筛选负责人"
                  options={[{value:"all",label:"全部"},{value:"none",label:"无负责人"},...[...owners].map(([value,label])=>({value,label}))]} />
              </div>
              <div className="ws-control">
                <span className="muted small">排序</span>
                <CustomSelect
                  value={sort}
                  onChange={(val) => setSort(val as SortKey)}
                  ariaLabel="排序"
                  options={[
                    { value: "recent", label: "最近活动" },
                    { value: "created", label: "创建时间" },
                    { value: "name", label: "名称" },
                  ]}
                />
              </div>
              {filtersActive && <button className="btn small ghost" onClick={clearFilters}>清除筛选</button>}
            </div>

            <div className="ws-controls-meta">
              {list && (
                <span className="muted small">
                  {filtersActive ? `显示 ${rows.length} / 共 ${(cards?.filter((c) => c.visibility === (archivedMode ? "archived" : "normal")).length ?? 0) + (archivedMode ? 0 : directory.length)} 项` : `共 ${rows.length} 项`}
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

          {loadError && <div role="alert">读取任务失败 <button className="btn small" onClick={refresh}>重试</button></div>}
          <ObjectSearchFeedback search={search} />
          <BoardLoading loading={cards === null && !loadError} viewMode={viewMode} />
          {list !== null && rows.length === 0 && (
            <EmptyState
              title={
                query
                  ? "没有匹配的任务。"
                  : !filtersActive
                    ? (archivedMode ? "还没有已归档的任务。" : "还没有未归档的任务。")
                    : "没有符合当前筛选条件的任务。"
              }
              hint={
                filtersActive
                  ? "调整或清除筛选条件即可看到全部任务。"
                  : (archivedMode ? "归档的任务会显示在这里，可以取消归档或永久删除。" : "创建任务，开始工作。")
              }
              actions={
                filtersActive ? (
                  <button className="btn small" onClick={clearFilters}>清除筛选</button>
                ) : !archivedMode ? (
                  <button className="btn small" onClick={() => setCreatingWs(true)}>+ 新建任务</button>
                ) : undefined
              }
            />
          )}

          {viewMode === "cards" ? (
            <div className="ws-grid board-grid">
              {rows.map(c => "route" in c ? <LinkedEntry key={c.ref_id} item={c} mode={viewMode} navigate={navigate} /> : (
                <WorkstreamCard key={c.id} card={c} mode="full" navigate={navigate} onArchive={archiveTask} onRestore={restoreTask} onDelete={setPurgeTarget} busy={Boolean(taskActionId) || bulkPurgeBusy} />
              ))}
            </div>
          ) : (
            <div className="task-list">
              {rows.map(c => {
                if ("route" in c) return <LinkedEntry key={c.ref_id} item={c} mode={viewMode} navigate={navigate} />;
                const summary = cardSummaryLine(c);
                return (
                  <article className="task-list-row" key={`list-${c.id}`}>
                    <button
                      type="button"
                      className="task-open"
                      onClick={() => navigate({ view: "workstream", workstreamId: c.id, initialTitle: c.title })}
                    >
                      <div className="task-list-title" title={c.title}>
                        <Icon name="tasks" />
                        <span>{c.title}</span>
                        {c.visibility === "archived" && <span className="badge warn">已归档</span>}
                      </div>
                      <div className="task-list-meta flow-card-stats">
                        <TaskStats card={c} />
                        {c.projects.map(p => {
                          const { name, workspace, label } = projectLabel(p);
                          return <span key={p.id} title={label} className="task-list-project">
                            {workspace ? <DeviceMark name={workspace} /> : <Icon name="project" />}
                            <span>{name}</span>
                          </span>;
                        })}
                        <span title={c.last_activity_at ?? c.updated_at}>
                          {timeAgo(c.last_activity_at ?? c.updated_at)}
                        </span>
                      </div>
                      <TaskProgress counts={c.counts} />
                      {summary && (
                        <div className="task-list-summary" title={summary}>
                          {summary}
                        </div>
                      )}
                    </button>
                    {(
                      <div className="task-list-actions" onClick={(e) => e.stopPropagation()}>
                        {c.visibility === "archived" ? <>
                          <button className="btn small ghost icon-button" aria-label={`取消归档${c.title}`} title="取消归档" disabled={Boolean(taskActionId) || bulkPurgeBusy} onClick={() => void restoreTask(c)}><Icon name="unarchive" /></button>
                          <button className="btn small ghost icon-button danger" aria-label={`永久删除${c.title}`} title="永久删除" disabled={Boolean(taskActionId) || bulkPurgeBusy} onClick={() => setPurgeTarget(c)}><Icon name="trash" /></button>
                        </> : <button className="btn small ghost icon-button" aria-label={`归档${c.title}`} title="归档" disabled={Boolean(taskActionId) || bulkPurgeBusy} onClick={() => void archiveTask(c)}><Icon name="archive" /></button>}
                      </div>
                    )}
                  </article>
                );
              })}
            </div>
          )}
      </div>

      {purgeTarget && (
        <Modal title="永久删除这项任务？" onClose={() => { if (!taskActionId) setPurgeTarget(null); }}>
          <div className="badge warn" style={{ display: "inline-block", marginBottom: 10 }}>不可撤销</div>
          <p style={{ margin: "0 0 12px", maxWidth: "72ch" }}>
            确定要永久删除 <b>{purgeTarget.title}</b> 吗？任务本身、项目关联、事项、活动记录、文档及所有版本、调度记录会被删除，会话及其历史会保留。
          </p>
          <DialogActions>
            <button className="btn" onClick={() => setPurgeTarget(null)} disabled={Boolean(taskActionId)}>取消</button>
            <button className="btn danger" onClick={purgeTask} disabled={Boolean(taskActionId)}>
              {taskActionId ? "删除中…" : "永久删除"}
            </button>
          </DialogActions>
        </Modal>
      )}

      {archivedMode && bulkPurgeOpen && archivedTasks.length > 0 && (
        <Modal
          title="删除全部"
          onClose={() => { if (!bulkPurgeBusy) setBulkPurgeOpen(false); }}
        >
          <p style={{ margin: "0 0 10px", maxWidth: "72ch" }}>
            确定要永久删除已归档的 <b>{archivedTasks.length} 个任务</b> 吗？
          </p>
          <div className="badge warn" style={{ display: "inline-block", marginBottom: 10 }}>
            此操作不可撤销，任务、项目关联、事项、活动记录、文档及所有版本、调度记录和摘要将被删除。
          </div>
          <p className="small" style={{ margin: "0 0 14px", maxWidth: "72ch" }}>
            工作路径、项目、会话及会话事件历史会保留。某个任务删除失败时，其他任务仍会继续处理，失败的任务会留在已归档。
          </p>
          <DialogActions>
            <button className="btn" onClick={() => setBulkPurgeOpen(false)} disabled={bulkPurgeBusy}>取消</button>
            <button className="btn danger" onClick={bulkPurge} disabled={bulkPurgeBusy}>
              {bulkPurgeBusy ? "删除中…" : "删除全部"}
            </button>
          </DialogActions>
        </Modal>
      )}

      {creatingWs && (
        <WorkstreamFormModal
          onClose={() => setCreatingWs(false)}
          onCreated={(w) => navigate({ view: "workstream", workstreamId: w.id, initialTitle: w.title })}
        />
      )}
    </div>
  );
}
