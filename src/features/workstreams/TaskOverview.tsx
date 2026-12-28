import type { ReactNode } from "react";
import CustomSelect from "../../components/CustomSelect";
import { Field, timeAgo } from "../../components/common";
import { DetailContent, DetailFields, DetailIdentifiers, DetailSection } from "../../components/DetailSection";
import Icon from "../../components/Icon";
import type { Task } from "../../mobile/contracts";
import { taskDate } from "../../taskDate";
import { taskLeadLabel } from "../../taskLabels";
import type { WorkstreamCardData } from "../../types";
import { TaskStats } from "./WorkstreamCard";
import TaskProgress from "./TaskProgress";

export function TaskOverview({ task, items, openLead, onHistory, children }: {
  task: Task | WorkstreamCardData;
  items?: { status?: string }[];
  openLead: (id: string) => void;
  onHistory?: () => void;
  children?: ReactNode;
}) {
  const lead = task.lead_session_id;
  const conclusion = task.status === "completed" ? "交付结论" : "上次交付结论";
  return <>
    <DetailSection sectionId="flow" label="当前进展" title={<><Icon name="pulse" />当前进展</>}
      actions={onHistory && <button type="button" className="btn ghost icon-button small"
        title="活动记录" aria-label="活动记录" onClick={onHistory}><Icon name="clock" /></button>}>
      <div className="task-overview flow-fields">
        <div className="flow-meta">
          <TaskStats card={task} compact />
          {"visibility" in task && task.visibility === "archived" && <span className="badge warn">已归档</span>}
          {task.due_at && <span className="task-due"><Icon name="clock" />{taskDate(task.due_at)} 截止</span>}
          {lead && <button type="button" className="link task-lead" aria-label="负责会话"
            title={`负责会话 · ${taskLeadLabel(task)}`} onClick={() => openLead(lead)}>
            <Icon name="chat" /><span className="truncate">{taskLeadLabel(task)}</span><Icon name="chevronRight" />
          </button>}
        </div>
        <TaskProgress counts={task.counts} items={items} />
        {children}
      </div>
    </DetailSection>
    {task.conclusion && <DetailSection sectionId="conclusion" label={conclusion}
      title={<><Icon name="check" />{conclusion}</>}>
      <DetailContent label="交付结论内容"><p className="detail-description">{task.conclusion}</p></DetailContent>
    </DetailSection>}
    {task.description?.trim() && <DetailSection sectionId="requirements" label="任务描述"
      title={<><Icon name="file" />需求与验收标准</>} defaultExpanded={task.status !== "completed"}>
      <DetailContent label="任务描述内容" className="task-requirements">
        <p className="detail-description">{task.description}</p>
      </DetailContent>
    </DetailSection>}
  </>;
}

export function ItemFilter({ filters, value, onChange }: {
  filters: { value: string; label: string; count: number }[];
  value: string; onChange: (filter: string) => void;
}) {
  return <CustomSelect ariaLabel="筛选事项" className="task-item-filter" value={value} onChange={onChange}
    prefix={<Icon name="filter" />}
    options={filters.map(f => ({ value: f.value, label: f.value === "all" ? f.label : f.label + " " + f.count }))} />;
}

export function TaskInfo({ task, openLead, children }: {
  task: Task | WorkstreamCardData;
  openLead: (id: string) => void;
  children: ReactNode;
}) {
  const lead = task.lead_session_id;
  return <>
    <DetailSection sectionId="properties" label="任务信息" title={<><Icon name="info" />任务信息</>}>
      <DetailFields>
        <Field label="负责会话" copyValue={lead} copyTitle="复制负责会话 ID">
          {lead ? <button type="button" className="link" title={lead} onClick={() => openLead(lead)}>
            {taskLeadLabel(task)}
          </button> : "未指定"}
        </Field>
        {task.created_at && <Field label="创建时间">{formatDate(task.created_at)}</Field>}
        {task.updated_at && <Field label="最近更新">{timeAgo(task.updated_at)}</Field>}
      </DetailFields>
    </DetailSection>
    {children}
    <DetailIdentifiers>
      <Field label="任务 ID" copyValue={task.id} copyTitle="复制任务 ID">
        <div className="mono" style={{ wordBreak: "break-all", userSelect: "all" }}>{task.id}</div>
      </Field>
    </DetailIdentifiers>
  </>;
}

/**
 * RFC3339 (UTC) → 本地 YYYY/MM/DD。不用 `toLocaleDateString()`（webview 语言不固定，
 * 格式会漂移），也不用 `slice(0, 10)`（那是 UTC 日期，本地可能已跨天）。
 */
function formatDate(iso: string | null | undefined): string {
  if (!iso) return "—";
  const t = new Date(iso);
  if (Number.isNaN(t.getTime())) return iso;
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${t.getFullYear()}/${pad(t.getMonth() + 1)}/${pad(t.getDate())}`;
}
