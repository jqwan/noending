import { SharedRounds } from "../workstreams/ExecutionRounds";
import { ItemFilter, TaskInfo, TaskOverview } from "../workstreams/TaskOverview";
import {taskLeadLabel,itemOutcome,needsStopCheck,itemRows,filterItems} from "../../taskLabels";
import { useState } from "react";
import { DetailLayout } from "../../components/DetailLayout";
import { DetailContent, DetailList, DetailListRow, DetailLoading, DetailSection } from "../../components/DetailSection";
import Icon from "../../components/Icon";
import Notice from "../../components/Notice";
import type { MobileApi, Task, TaskDetail } from "../../mobile/contracts";
import { useRead } from "../../mobile/hooks";
import type { LinkedSource } from "./linked";
import type { Destination } from "./clients";

type Read = { api: MobileApi; onError: (e: unknown) => void };
function Item({ item, rounds, states }: { states: string[]; rounds: TaskDetail["dispatches"]; item: TaskDetail["items"][number] }) {
  const check = rounds?.some(needsStopCheck);
  const outcome = itemOutcome(item, rounds?.[0]);
  return <DetailSection sectionId={"item-" + item.id} variant="row" label={item.title} defaultExpanded={false}
    title={<span>{item.title}</span>}
    status={check && <span className="flow-warn">请核实原执行已停止后再改派。</span>}
    actions={states.map(state => <span key={state} className="task-state" data-state={state}>{state}</span>)}>
    <DetailContent label="事项详情" className="linked-prose">
      {outcome && <p><strong>{outcome.label}</strong>{"\n"}{outcome.text}</p>}
      {item.description && <p><strong>工作要求</strong>{"\n"}{item.description}</p>}
      <SharedRounds item={item} rounds={rounds} />
    </DetailContent>
  </DetailSection>;
}

export default function LinkedTask({ task, source, api, onError, open }: Read & {
  task: Task; source: LinkedSource; open: (target: Destination) => void;
}) {
  const [filter, setFilter] = useState("all");
  const [revision, setRevision] = useState(0);
  const { data, error } = useRead(() => api.task(task.id), (Date.parse(task.updated_at ?? "") || 0) + revision, onError);
  const projects = source.projects.filter(p => task.project_ids?.includes(p.id));
  const {shown, filters} = filterItems(itemRows(data?.items ?? [], data?.dispatches), filter, true);
  const flow = data ?? task;
  const openLead = (id: string) => open({ kind: "session", id, title: taskLeadLabel(flow) });
  return <DetailLayout panel={<TaskInfo task={flow} openLead={openLead}>
    <DetailSection sectionId="projects" label="关联项目" title={<><Icon name="project" />关联项目（{projects.length}）</>}>
      <DetailList label="关联项目列表">{projects.map(p => <DetailListRow key={p.id} icon={<Icon name="project" />} title={p.name}
        onOpen={() => open({ kind: "project", id: p.id, title: p.name })} />)}
        {!projects.length && <p className="detail-empty">未关联项目</p>}
      </DetailList>
    </DetailSection>
  </TaskInfo>}>
    <TaskOverview task={flow} items={data?.items} openLead={openLead} />
    {error ? <Notice>{error} <button className="btn small" onClick={() => setRevision(n => n+1)}>重试</button></Notice> :
      !data ? <DetailLoading>正在读取任务…</DetailLoading> : <>
        <DetailSection sectionId="items" label="任务事项" title={<><Icon name="tasksExpanded" />事项（{shown.length}）</>}
          actions={({expanded}) => expanded && data.items.length > 0 &&
            <ItemFilter filters={filters} value={filter} onChange={setFilter} />}>
          {shown.map(({item,history,states}) => <Item key={item.id} item={item} states={states} rounds={history} />)}
          {!shown.length && <p className="detail-empty">{data.items.length ? "没有符合条件的事项" : "暂无事项"}</p>}
        </DetailSection>
      </>}
  </DetailLayout>;
}
