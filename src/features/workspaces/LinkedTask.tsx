import { TaskStats } from "../workstreams/WorkstreamCard";
import TaskProgress from "../workstreams/TaskProgress";
import {dispatchRecord,needsStopCheck,itemRows,reviewText} from "../../taskLabels";
import { useState } from "react";
import { Field } from "../../components/common";
import { DetailLayout } from "../../components/DetailLayout";
import { DetailContent, DetailFields, DetailIdentifiers, DetailList, DetailListRow, DetailLoading, DetailSection } from "../../components/DetailSection";
import Icon from "../../components/Icon";
import Notice from "../../components/Notice";
import type { MobileApi, Task, TaskDetail } from "../../mobile/contracts";
import { useRead } from "../../mobile/hooks";
import { taskDate } from "../../taskDate";
import { itemStatus, priorityLabels, taskStatus } from "../workstreams/taskSpace";
import type { LinkedSource } from "./linked";
import type { Destination } from "./clients";

type Read = { api: MobileApi; onError: (e: unknown) => void };
function Document({ api, id, doc, onError }: Read & { id: string; doc: NonNullable<TaskDetail["documents"]>[number] }) {
  const { data, error } = useRead(() => api.taskDocument!(id, doc.id, doc.version), doc.version, onError);
  if (error) return <Notice>{error}</Notice>;
  return data ? <DetailContent label={data.title} className="linked-prose">{data.body || "暂无正文"}</DetailContent>
    : <DetailLoading>正在读取文档…</DetailLoading>;
}

function Item({ item, rounds, flags }: { flags: string[]; rounds: TaskDetail["dispatches"]; item: TaskDetail["items"][number] }) {
  const stage = item.status && itemStatus[item.status];
  const states = [...new Set([...flags, stage])].filter(Boolean);
  const hint = item.blocker || item.next_step;
  const check = rounds?.some(needsStopCheck);
  return <DetailSection sectionId={"item-" + item.id} variant="row" label={item.title} defaultExpanded={false}
    title={<span>{item.title}</span>}
    status={(hint || check) && <>
      {hint && <div className="flow-wrap small">{hint}</div>}
      {check && <span className="flow-warn">请核实原执行已停止后再改派。</span>}
    </>}
    actions={states.map(state => <span key={state} className="task-state" data-state={state}>{state}</span>)}>
    <DetailContent label="事项详情" className="linked-prose">
      {item.description}
      {rounds?.map(d=><p key={d.id} title={d.target_session_id || undefined}>第 {d.round} 轮 · {dispatchRecord(d)}</p>)}
      {[["阻碍", item.blocker], ["当前进展", item.progress], ["下一步", item.next_step],
        ["交付版本", item.result_version], ["验收", reviewText(item.review)], ["证据", item.evidence]].map(([label, value]) =>
        value && <p key={label}><strong>{label}</strong>{"\n"}{value}</p>)}
    </DetailContent>
  </DetailSection>;
}

export default function LinkedTask({ task, source, api, onError, open }: Read & {
  task: Task; source: LinkedSource; open: (target: Destination) => void;
}) {
  const [filter, setFilter] = useState("");
  const [opened, setOpened] = useState("");
  const [revision, setRevision] = useState(0);
  const { data, error } = useRead(() => api.task(task.id), (Date.parse(task.updated_at ?? "") || 0) + revision, onError);
  const projects = source.projects.filter(p => task.project_ids?.includes(p.id));
  const counts = data?.counts;
  const rows = itemRows(data?.items ?? [], data?.dispatches);
  const focused = rows.filter(row => row.flags.length);
  const filtered = filter === "attention" ? focused : rows.filter(row => !filter || row.item.status === filter);
  const flow = data ?? task;
  return <DetailLayout panel={<>
    <DetailSection sectionId="properties" label="任务信息" title={<><Icon name="info" />任务信息</>}>
      <DetailFields>
        <Field label="负责人">{flow.owner_name || "无负责人"}</Field>
        {flow.lead_session_id && <Field label="负责会话">{flow.lead_session_id}</Field>}
        {flow?.status && <Field label="状态">{taskStatus[flow.status as keyof typeof taskStatus]}</Field>}
        {flow?.priority && <Field label="优先级">{priorityLabels[flow.priority as keyof typeof priorityLabels]}</Field>}
        {flow?.due_at && <Field label="截止日期">{taskDate(flow.due_at)}</Field>}
        {counts && <Field label="完成进度">{counts.completed} / {counts.total}</Field>}
      </DetailFields>
    </DetailSection>
    <DetailSection sectionId="projects" label="关联项目" title={<><Icon name="project" />关联项目（{projects.length}）</>}>
      <DetailList label="关联项目列表">{projects.map(p => <DetailListRow key={p.id} icon={<Icon name="project" />} title={p.name}
        onOpen={() => open({ kind: "project", id: p.id, title: p.name })} />)}
        {!projects.length && <p className="detail-empty">未关联项目</p>}
      </DetailList>
    </DetailSection>
    <DetailIdentifiers><Field label="任务 ID" copyValue={task.id}>{task.id}</Field></DetailIdentifiers>
  </>}>
    <DetailSection sectionId="flow" label="当前进展" title={<><Icon name="pulse" />当前进展</>}>
      <div className="flow-fields task-overview">
        <div className="flow-meta"><TaskStats card={flow} /></div>
        <TaskProgress counts={flow.counts} />
        {flow.conclusion && <div className="flow-result flow-wrap">交付结论 · {flow.conclusion}</div>}
      </div>
    </DetailSection>
    <DetailSection defaultExpanded={false} sectionId="description" label="任务描述" title={<><Icon name="info" />任务描述</>}>
      <DetailContent label="说明" className="linked-prose">{(data ?? task).description || "暂无说明"}
      </DetailContent>
    </DetailSection>
    {error ? <Notice>{error} <button className="btn small" onClick={() => setRevision(n => n+1)}>重试</button></Notice> :
      !data ? <DetailLoading>正在读取任务…</DetailLoading> : <>
        <DetailSection sectionId="items" label="任务事项" title={<><Icon name="tasks" />任务事项</>}
          actions={counts && <div className="settings-seg task-linked-filters" role="group" aria-label="筛选事项">
            {([["", "全部", counts.total], ["attention", "需关注", focused.length], ["blocked", "受阻", counts.blocked], ["review", "待验收", counts.review]] as const)
              .map(([key, label, count]) => <button key={key} className={key === filter ? "on" : ""} aria-pressed={key === filter}
                onClick={() => setFilter(key)}>{label} {count}</button>)}
          </div>}>
          {filtered.map(({item,history,flags}) => <Item key={item.id} item={item} flags={flags} rounds={history} />)}
          {!filtered?.length && <p className="detail-empty">{filter ? "没有符合条件的事项" : "暂无事项"}</p>}
        </DetailSection>
        {api.taskDocument && !!data.documents?.length && <DetailSection sectionId="documents" label="共享文档"
          title={<><Icon name="file" />共享文档（{data.documents.length}）</>}>
          <DetailList label="共享文档列表">{data.documents.map(doc => <div key={doc.id}>
            <DetailListRow icon={<Icon name="file" />} title={doc.title} meta={"第 " + doc.version + " 版"}
              onOpen={() => setOpened(doc.id === opened ? "" : doc.id)} />
            {doc.id === opened && <Document key={doc.version} id={task.id} doc={doc} api={api} onError={onError} />}
          </div>)}</DetailList>
        </DetailSection>}
      </>}
  </DetailLayout>;
}
