import { notifyDataChanged } from "../../app/routes";
import CustomSelect from "../../components/CustomSelect";
import { itemStatus, options, type Overview, type FlowItem } from "./taskSpace";
import { recentFirst } from "../../components/detailOrder";
import { DetailContent, DetailLoading, DetailSection } from "../../components/DetailSection";
import { useCallback, useEffect, useRef, useState } from "react";
import { api } from "../../api";
import Icon from "../../components/Icon";
import { useRefreshSignal } from "../../components/common";
import type { SummaryDocument, SummaryItem, TaskItem } from "../../types";
import SummaryContent, { SummaryControls, useSummaryExpansion } from "../sessions/SummaryContent";
import TaskItemEditor, { type ItemEditorState } from "./TaskItemEditor";
import { taskItemsResource } from "./taskResources";

export function ItemStatus({ item }: {item: FlowItem}) {
  const tone = { pending:"", active:"accent", review:"accent", blocked:"warn", completed:"success", cancelled:"" }[item.status];
  return <span className={"badge " + tone}>{itemStatus[item.status]}</span>;
}
export function itemByline(item: FlowItem) {
  const invited = item.invitee_id && "待 " + (item.invitee_name || item.invitee_id.slice(0,8)) + " 确认";
  return [item.executor_name || item.executor_id?.slice(0,8), invited, item.blocker || item.next_step || item.progress].filter(Boolean).join(" · ");
}

type Draft = { original: TaskItem | null; index: number | null; base: SummaryDocument; item: SummaryItem };
const documentOf = (items: TaskItem[]): SummaryDocument => ({ items: items.map(({ id, title, description, details }) => ({ id, title, description, details })) });

export default function TaskItems({ taskId, task, onOpen, archived, statusFilter, onStatus }: {
  statusFilter?: string; onStatus?: (value: string) => void;
  taskId: string; task?: Overview; onOpen?: (id: string) => void; archived?: boolean;
}) {
  const [localFilter, setLocalFilter] = useState("all");
  const filter = statusFilter ?? localFilter;
  const setFilter = onStatus ?? setLocalFilter;
  const [owner, setOwner] = useState("all");
  const rows = new Map(task?.items.map(row => [row.id, row]));
  const owners = new Map(task?.items.flatMap(row => row.executor_id ? [[row.executor_id, row.executor_name || row.executor_id] as const] : []));
  const snapshot = taskItemsResource.useValue(taskId);
  const items = snapshot ?? [];
  const loading = snapshot === undefined;
  const [error, setError] = useState("");
  const [draft, setDraft] = useState<Draft | null>(null);
  const [busy, setBusy] = useState(false);
  const expansion = useSummaryExpansion(documentOf(items));
  const active = useRef(true);
  const writing = useRef(false);
  const generation = useRef(0);
  const refresh = useCallback(async () => {
    const request = ++generation.current;
    try {
      await taskItemsResource.refresh(taskId);
    } catch (failure) {
      if (active.current && request === generation.current) setError(`读取任务事项失败：${String(failure)}`);
    }
  }, [taskId]);
  useEffect(() => {
    active.current = true; void refresh();
    const focused = () => { void refresh(); };
    const timer = window.setInterval(() => { if (!document.hidden) void refresh(); }, 3000);
    window.addEventListener("focus", focused);
    return () => { active.current = false; ++generation.current; window.clearInterval(timer); window.removeEventListener("focus", focused); };
  }, [refresh]);
  useRefreshSignal(refresh);
  const mutate = async (action: () => Promise<unknown>) => {
    if (writing.current) return;
    writing.current = true; setBusy(true); setError("");
    try {
      await action();
      if (!active.current) return;
      setDraft(null);
      await refresh();
      notifyDataChanged([]);
    } catch (failure) {
      if (active.current) { setError(`操作失败：${String(failure)}。请核对最新事项后重试。`); void refresh(); }
    } finally { writing.current = false; if (active.current) setBusy(false); }
  };
  const start = (original: TaskItem | null) => {
    const base = documentOf(items);
    const index = original ? items.findIndex(item => item.id === original.id) : null;
    setDraft({ original, base, index, item: original ? structuredClone(base.items[index!]) : { id: "", title: "", description: "", details: [] } });
    setError("");
  };
  const stale = Boolean(draft?.original && items.find(item => item.id === draft.original?.id)?.revision !== draft.original.revision);
  const save = (remove = false) => {
    if (!draft || stale || busy || archived) return;
    const previous = draft.original;
    if (remove) {
      if (previous) void mutate(() => api.deleteTaskItem(taskId, previous.id, previous.revision));
      return;
    }
    const title = draft.item.title.trim();
    if (!title || /[\r\n]/.test(title)) { setError("请填写非空单行事项标题。"); return; }
    const content = { title, description: draft.item.description.trim() };
    void mutate(() => previous
      ? api.updateTaskItem(taskId, previous.id, previous.revision, { ...content, details: draft.item.details.map(text => text.trim()).filter(Boolean) })
      : api.createTaskItem(taskId, content));
  };
  const editorState: ItemEditorState = {
    draft, saving: busy, available: !loading && !busy && !archived, stale, error,
    save, cancel: () => { if (!busy) { setDraft(null); setError(""); } },
    change: item => { if (!busy) setDraft(current => current ? { ...current, item } : current); },
  };
  const editor = draft && <TaskItemEditor editor={editorState} showDetails={Boolean(draft.original)} />;
  const actions = (summary: SummaryItem) => {
    const item = items.find(item => item.id === summary.id)!;
    return !archived && <button type="button" className="btn ghost icon-button small" title="编辑事项" aria-label={`编辑事项：${item.title}`} disabled={busy || Boolean(draft)} onClick={() => start(item)}><Icon name="edit" /></button>;
  };
  const matches = items.filter(item => {
    const row = rows.get(item.id);
    return (filter === "all" || row?.status === filter) && (owner === "all" || row?.executor_id === owner);
  });
  const rank = new Map(task?.items.map((row, index) => [row.id,index]));
  const ordered = task ? matches.sort((a,b) => (rank.get(a.id) ?? -1) - (rank.get(b.id) ?? -1))
    : recentFirst(matches, item => item.updated_at);
  return <DetailSection sectionId="items" label="任务事项" title={<><Icon name="tasks" /><span>任务事项{!loading && `（${items.length}）`}</span></>} actions={({ expand }) => <><SummaryControls expansion={expansion} disabled={Boolean(draft)} />{!archived && <button type="button" className="btn ghost icon-button small" aria-label="新增事项" title="新增事项" disabled={loading || busy || Boolean(draft)} onClick={() => { expand(); setFilter("all"); setOwner("all"); start(null); }}><Icon name="plus" /></button>}</>} status={<>
      {error && !draft && <div role="alert"><span>{error}</span><button type="button" className="btn ghost small" disabled={busy} onClick={() => { setError(""); void refresh(); }}>重新读取</button></div>}
    </>}>


    {loading ? (!error && <DetailLoading>读取任务事项…</DetailLoading>) : <>
      {task && !!items.length && <div className="flow-filters">
        <CustomSelect value={filter} onChange={setFilter} ariaLabel="筛选事项状态" disabled={!!draft}
          options={[{value:"all",label:"全部状态"}, ...options(itemStatus)]} />
        <CustomSelect value={owner} onChange={setOwner} ariaLabel="筛选执行会话" disabled={!!draft}
          options={[{value:"all",label:"全部执行会话"}, ...Array.from(owners, ([value,label]) => ({value,label}))]} />
        {(filter !== "all" || owner !== "all") && <button className="btn ghost small" onClick={() => {setFilter("all"); setOwner("all");}}>重置</button>}
      </div>}
      {!!items.length && !matches.length && <span className="detail-empty">没有符合条件的事项</span>}
      {draft && !draft.original && editor}
      <DetailContent label="任务事项内容" className="md-body"><SummaryContent
        renderMeta={summary => {
          const row = rows.get(summary.id);
          return row && <button className="flow-byline" disabled={!!draft} type="button" aria-label={"查看事项：" + row.title} onClick={() => onOpen?.(row.id)}>
            {row.pinned && <Icon name="pin"/>}<ItemStatus item={row}/><span className="flow-cut">{itemByline(row)}</span><Icon name="chevronRight"/>
          </button>;
        }}
        expansion={expansion} actions={actions} editing={Boolean(draft)}
        renderEditor={item => draft?.original?.id === item.id ? editor : null}
      >{documentOf(ordered)}</SummaryContent></DetailContent>
      {items.length === 0 && !draft && <div className="small muted">暂无任务事项</div>}
      {draft?.original && !matches.some(item => item.id === draft.original?.id) && editor}
    </>}
  </DetailSection>;
}
