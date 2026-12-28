import { useCallback, useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import type { SessionTaskWork, SessionTaskWorkItem } from "../../mobile/contracts";
import type { Route } from "../../app/routes";
import { DetailList, DetailListRow, DetailLoading, DetailSection } from "../../components/DetailSection";
import Icon from "../../components/Icon";
import Notice from "../../components/Notice";
import { useRefreshSignal } from "../../components/common";
import { itemStatus, taskStatus } from "../../taskLabels";

export type { SessionTaskWork, SessionTaskWorkItem };

export function SessionTaskWorkList({ rows, open }: {
  rows: SessionTaskWork[];
  open: (task: SessionTaskWork, item?: SessionTaskWorkItem) => void;
}) {
  if (!rows.length) return null;
  return <DetailSection sectionId="session-task-work" label="当前任务与事项"
    title={<><Icon name="tasks" />任务与事项（{rows.length}）</>}>
    {rows.map(task => <DetailSection key={`${task.task_id}:${task.role}`}
      sectionId={`session-task-work-${task.task_id}-${task.role}`}
      label={`${task.title}事项`} variant="row" defaultExpanded={false}
      title={task.title}
      status={<span className="small muted">{task.role === "lead" ? "负责任务" : "执行事项"} · {taskStatus[task.status as keyof typeof taskStatus] ?? task.status}</span>}
      actions={<button type="button" className="btn ghost small"
        aria-label={`打开任务 ${task.title}`} onClick={() => open(task)}>
        <Icon name="arrowRight" />
      </button>}>
      {task.items.length ? <DetailList label={`${task.title}事项列表`} compact>
        {task.items.map(item => <DetailListRow key={item.id} title={item.title}
          openLabel={`打开事项 ${item.title}`}
          meta={<span className="badge muted">{item.activity_status ?? (item.blocked ? "受阻" : itemStatus[item.status as keyof typeof itemStatus] ?? item.status)}</span>}
          onOpen={() => open(task, item)} />)}
      </DetailList> : <p className="detail-empty">暂无进行中的事项</p>}
    </DetailSection>)}
  </DetailSection>;
}

export function sessionWorkRoute(task: SessionTaskWork, item?: SessionTaskWorkItem): Route {
  return { view: "workstream", workstreamId: task.task_id, initialTitle: task.title,
    itemId: item?.id, dispatchId: item?.dispatch_id ?? undefined };
}

export function useSessionTaskWork(sessionId: string) {
  const [rows, setRows] = useState<SessionTaskWork[] | null>(null);
  const [error, setError] = useState("");
  const [loading, setLoading] = useState(true);
  const request = useRef(0);
  const refresh = useCallback(() => {
    const current = ++request.current;
    setLoading(true);
    void invoke<SessionTaskWork[]>("session_task_work", { sessionId })
      .then(value => {
        if (current !== request.current) return;
        setRows(value);
        setError("");
      })
      .catch(reason => {
        if (current === request.current) setError(String(reason));
      })
      .finally(() => {
        if (current === request.current) setLoading(false);
      });
  }, [sessionId]);
  useEffect(() => {
    refresh();
    return () => { request.current++; };
  }, [refresh]);
  useRefreshSignal(refresh);

  return { rows: error ? null : rows, loading, error, refresh };
}

export function SessionWorkPanel({ data, navigate, includeLead = false }: {
  data: ReturnType<typeof useSessionTaskWork>;
  navigate: (route: Route) => void;
  includeLead?: boolean;
}) {
  const { rows, error, loading, refresh } = data;
  const visible = rows?.filter(task => includeLead || task.role !== "lead");
  if (error) return <DetailSection sectionId="session-task-work-error" label="当前任务与事项"
    title={<><Icon name="tasks" />任务与事项</>}>
    <Notice>{error} <button type="button" className="btn small" onClick={refresh}>重试</button></Notice>
  </DetailSection>;
  if (visible?.length) return <SessionTaskWorkList rows={visible}
    open={(task, item) => navigate(sessionWorkRoute(task, item))} />;
  return loading ? <DetailLoading>正在读取任务…</DetailLoading> : null;
}

export default function SessionTaskWorkPanel({ sessionId, navigate, includeLead }: {
  sessionId: string;
  navigate: (route: Route) => void;
  includeLead?: boolean;
}) {
  const data = useSessionTaskWork(sessionId);
  return <SessionWorkPanel data={data} navigate={navigate} includeLead={includeLead} />;
}
