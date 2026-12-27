import { useBoard, byName, byRecent } from "../../hooks/useBoard";
import ArchiveTaskDialog from "./ArchiveTaskDialog";
import { projectLabel } from "./taskPeers";
import { pendingMerge } from "./development";
import { taskLeadLabel } from "../../taskLabels";
import { DeviceMark, linkedKey } from "../workspaces/linked";
import { boardRows, matchesLinked, useBoardWorkspaces, useLinkedItems, LinkedEntry } from "../workspaces/LinkedItems";
import BoardLoading from "../../components/BoardLoading";
import BoardToolbar, { boardCount } from "../../components/BoardToolbar";
import DialogActions from "../../components/DialogActions";
import { useObjectMatches, ObjectSearchFeedback } from "../search/useObjectMatches";
import { useViewScroll } from "../../hooks/useViewState";
import { useEffect, useMemo, useState } from "react";
import { api } from "../../api";

import PageHeader from "../../layout/PageHeader";
import EmptyState from "../../components/EmptyState";
import Notice from "../../components/Notice";
import Icon from "../../components/Icon";
import { Modal } from "../../components/common";
import { showToast } from "../../components/Toast";
import { options, taskStatus, priorityLabels } from "./taskSpace";
import WorkstreamCard from "./WorkstreamCard";
import WorkstreamFormModal from "./WorkstreamFormModal";
import { useWorkstreamCards } from "./useWorkstreamCards";
import { type WorkstreamCardData } from "../../types";
import type { Route, ViewAction, WorkstreamScope } from "../../app/routes";
import "./TaskBoard.css";

function states(task: Pick<WorkstreamCardData, "status" | "development"> & { counts?: { review?: number; blocked?: number } }) {
  const result: string[] = task.status ? [task.status] : [];
  if (task.counts?.blocked) result.push("blocked");
  if (task.counts?.review) result.push("review");
  if (task.development?.some(pendingMerge)) result.push("pending_merge");
  return result;
}

type BoardProps = {
  navigate: (r: Route) => void;
  action?: ViewAction;
  scope?: WorkstreamScope;
  actionSeq: number;
};

export default function WorkstreamsView({ navigate, action, scope, actionSeq }: BoardProps) {
  const { cards, refresh, loadError } = useWorkstreamCards();
  const [creatingWs, setCreatingWs] = useState(false);
  const archivedMode = scope === "archived";
  const board = useBoard("workstreams", [byRecent, { value: "created", label: "创建时间", desc: true }, byName], archivedMode ? "archive" : "");
  const { match, active: filtersActive, viewMode, sort, query } = board;
  const workspaces = useBoardWorkspaces(archivedMode);
  const scopedCards = useMemo(() => cards?.filter(card =>
    card.visibility === (archivedMode ? "archived" : "normal")) ?? null, [cards, archivedMode]);
  const [bulkPurgeOpen, setBulkPurgeOpen] = useState(false);
  const [bulkPurgeBusy, setBulkPurgeBusy] = useState(false);
  const [taskActionId, setTaskActionId] = useState<string | null>(null);
  const [archiveTarget, setArchiveTarget] = useState<WorkstreamCardData | null>(null);
  const [purgeTarget, setPurgeTarget] = useState<WorkstreamCardData | null>(null);

  // 页面动作随 Route 到达（palette → New Workstream）：actionSeq 让「已在 Workstreams 页」
  // 的重复命令同样触发。
  useEffect(() => {
    if (action === "new") setCreatingWs(true);
  }, [action, actionSeq]);

  const remoteProjects = useLinkedItems("project");
  const projectOptions = useMemo(() => {
    const projects = new Map<string, { name: string; workspace?: string; origin?: string; agent?: boolean }>();
    if (match("workspace", "local")) for (const card of scopedCards ?? []) {
      for (const project of card.projects) projects.set(project.id, { ...projectLabel(project), agent: project.is_agent });
    }
    if (!archivedMode) for (const p of remoteProjects) {
      if (match("workspace", p.route.origin)) projects.set(p.ref_id, { name: p.title, workspace: p.name, origin: p.route.origin, agent: p.isAgent });
    }
    return [...projects.entries()].sort((a, b) => a[1].name.localeCompare(b[1].name, "zh-Hans"))
      .map(([value, { name, workspace, origin, agent }]) => ({
        value, label: name, icon: workspace ? <DeviceMark name={workspace} origin={origin} /> : agent ? <Icon name="spark" /> : undefined,
      }));
  }, [scopedCards, archivedMode, remoteProjects, match]);
  const directory = useLinkedItems("workstream");
  const owners = new Map<string, {label: string; icon?: React.ReactNode}>();
  if (match("workspace", "local")) for (const task of scopedCards ?? []) {
    if (task.lead_session_id) owners.set(task.lead_session_id, { label: taskLeadLabel(task) });
  }
  if (!archivedMode) for (const item of directory) {
    const key = item.task?.lead_session_id;
    if (key && match("workspace", item.route.origin)) owners.set(linkedKey(item.route.origin, key),
      { label: taskLeadLabel(item.task), icon: <DeviceMark name={item.name} origin={item.route.origin}/> });
  }
  const candidates = useMemo(() => scopedCards?.filter(card => match("workspace", "local")
    && match("status", states(card)) && match("priority", card.priority ?? "normal")
    && match("owner", card.lead_session_id || "none")
    && match("project", card.projects.length ? card.projects.map(p => p.id) : ["none"])
  ) ?? null, [scopedCards, match]);
  const linked = archivedMode ? [] : directory.filter(item => {
    const lead = item.task?.lead_session_id;
    return item.task && match("workspace", item.route.origin) && match("status", states(item.task))
      && match("priority", item.task.priority ?? "normal")
      && match("owner", lead ? linkedKey(item.route.origin, lead) : "none")
      && match("project", item.projects?.length ? item.projects : ["none"]) && matchesLinked(item, query);
  });
  const candidateIds = useMemo(() => candidates?.map(item => item.id) ?? [], [candidates]);
  const search = useObjectMatches("workstream", query, cards, candidateIds);
  const list = useMemo(() => {
    if (!candidates || search.pending || search.error) return null;
    return candidates
      .filter((c) => !search.ids || search.ids.has(c.id));
  }, [candidates, search]);
  const rows = boardRows(list, linked, sort);
  if (board.reverse) rows.reverse();

  const total = (scopedCards?.length ?? 0) + (archivedMode ? 0 : directory.length);
  const archivedTasks = archivedMode ? scopedCards ?? [] : [];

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

  const scrollRef = useViewScroll("workstreams.scroll", cards !== null);

  return (
    <div className="main board-page">
      <PageHeader count={boardCount(list ? rows.length : undefined, total, filtersActive)}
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
        <BoardToolbar board={board} searchLabel="搜索任务" placeholder="搜索标题、描述或任务 ID" workspaces={workspaces}
          groups={[
            { key: "project", label: "项目", options: [...projectOptions, { value: "none", label: "无项目" }] },
            { key: "status", label: "状态", options: [...options(taskStatus),
              { value: "blocked", label: "受阻" }, { value: "review", label: "待验收" },
              { value: "pending_merge", label: "待合并" }] },
            { key: "owner", label: "负责会话", options: [{ value: "none", label: "未指定" },
              ...[...owners].map(([value, owner]) => ({ value, ...owner }))] },
            { key: "priority", label: "优先级", options: options(priorityLabels) },
          ]}/>

        {loadError && <Notice>读取任务失败 <button className="btn small" onClick={refresh}>重试</button></Notice>}
        <ObjectSearchFeedback search={search} />
        <BoardLoading loading={cards === null && !loadError} viewMode={viewMode} />
        {list && !loadError && rows.length === 0 && (
          <EmptyState
            title={filtersActive ? "没有匹配的任务" : archivedMode ? "还没有已归档的任务" : "还没有任务"}
            hint={filtersActive ? "换个关键词，或清除筛选条件。" : archivedMode ? "归档的任务会显示在这里。" : "新建任务，安排要完成的工作。"}
            actions={!filtersActive && !archivedMode && (
              <button className="btn small" onClick={() => setCreatingWs(true)}><Icon name="plus" />创建任务</button>
            )}
          />
        )}

        {rows.length > 0 && (
          <div className={viewMode === "cards" ? "ws-grid board-grid" : "task-list"}>
            {rows.map(c => "route" in c
              ? <LinkedEntry key={c.ref_id} item={c} mode={viewMode} navigate={navigate} />
              : <WorkstreamCard key={c.id} card={c} mode={viewMode === "cards" ? "full" : "list"} navigate={navigate}
                  onArchive={setArchiveTarget} onRestore={restoreTask} onDelete={setPurgeTarget} busy={Boolean(taskActionId) || bulkPurgeBusy} />)}
          </div>
        )}
      </div>

      {archiveTarget && <ArchiveTaskDialog task={archiveTarget} onClose={() => setArchiveTarget(null)}
        onArchived={() => showToast(`已归档「${archiveTarget.title}」`)} />}

      {purgeTarget && (
        <Modal title="永久删除这项任务？" onClose={() => { if (!taskActionId) setPurgeTarget(null); }}>
          <div className="badge warn" style={{ display: "inline-block", marginBottom: 10 }}>不可撤销</div>
          <p style={{ margin: "0 0 12px", maxWidth: "72ch" }}>
            确定要永久删除 <b>{purgeTarget.title}</b> 吗？任务本身、项目关联、事项、活动记录、调度记录会被删除，会话及其历史会保留。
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
            此操作不可撤销，任务、项目关联、事项、活动记录、调度记录将被删除。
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
