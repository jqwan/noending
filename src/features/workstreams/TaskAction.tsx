import { useState } from "react";
import type { AgentTool } from "../../types";
import { agentDisplayLabel, sessionDisplayTitle } from "../sessions/sessionDisplay";
import { ActionDialog, ReadFailure } from "../../components/ActionDialog";
import { SearchField } from "../../components/BoardToolbar";
import DialogChoice from "../../components/DialogChoice";
import CustomSelect from "../../components/CustomSelect";
import DialogActions from "../../components/DialogActions";
import { showToast } from "../../components/Toast";
import { taskDate } from "../../taskDate";
import { itemStatus, options, priorityLabels, taskStatus, useSpaceQuery, useTaskWrite, type FlowItem, type Overview } from "./taskSpace";

export type Intent = { type: "create" | "edit" | "review" | "transfer" | "close" | "configure"; task: Overview; item?: FlowItem };
const titles = { create:"新建事项", edit:"更新事项", review:"完成自办事项", transfer:"指定负责会话", close:"交付任务", configure:"设置任务" };

interface LeadCandidate {
  session_id: string;
  project_name: string | null;
  title: string | null;
  tool: AgentTool;
}

function LeadPicker({task, selected, select}: {task: Overview; selected: string; select:(id:string)=>void}) {
  const [search, setSearch] = useState("");
  const { value, error, retry } = useSpaceQuery<{items: LeadCandidate[]}>(task.id, {kind:"task_leads"});
  const query = search.trim().toLowerCase();
  const rows = value?.items.flatMap(({session_id, project_name, title, tool}) => {
    if (session_id === task.lead_session_id) return [];
    const name = sessionDisplayTitle(title);
    const subtitle = [agentDisplayLabel(tool), session_id.slice(0, 8), project_name || "独立会话"].join(" · ");
    if (query && ![name, subtitle, session_id, tool].join(" ").toLowerCase().includes(query)) return [];
    return [<DialogChoice key={session_id} type="radio" group="lead-session" icon="chat"
      name={name} ariaLabel={name + " · " + subtitle} description={<span title={session_id}>{subtitle}</span>}
      checked={session_id === selected} onChange={() => select(session_id)} />];
  });
  return <div className="dialog-picker">
    <SearchField label="搜索负责会话" placeholder="搜索会话、项目、运行工具或 ID" value={search}
      onChange={text => { setSearch(text); select(""); }} dialogAutoFocus />
    {error ? <ReadFailure message={error} retry={retry} />
      : !rows ? <p className="detail-empty" role="status">正在读取会话…</p>
      : rows.length ? <div className="dialog-picker-list" role="radiogroup" aria-label="负责会话">{rows}</div>
      : <p className="detail-empty">{query ? "没有匹配的会话。" : "暂无可用会话，请先关联项目或新建会话。"}</p>}
  </div>;
}

// Keep the inspected revision fixed across polling refreshes.
export default function TaskAction({intent, onClose}: {intent:Intent; onClose:()=>void}) {
  const {type,task,item} = intent;
  const write = useTaskWrite(task.id);
  const [text,setText] = useState("");
  const [target,setTarget] = useState("");
  const [phase,setPhase] = useState(task.status === "draft" && task.lead_session_id && !task.needs_takeover
    ? "active" : task.status);
  const [priority,setPriority] = useState(task.priority);
  const [due,setDue] = useState(task.due_at ? taskDate(task.due_at).replace(" ","T") : "");
  const closed = task.status==="completed" || task.status==="cancelled";
  const reopen = item?.status==="completed" || item?.status==="cancelled";
  const [draft,setDraft] = useState({
    title:item?.title ?? "", description:item?.description ?? "",
    status:reopen ? "active" : item?.status ?? "pending",
  });
  const field = (key:"title"|"description", label:string, required=false) =>
    <label className="field"><span>{label}</span><textarea rows={key==="title" ? 1 : 5} value={draft[key]} required={required}
      onChange={e => setDraft({...draft,[key]:e.target.value})}/></label>;
  const submit = async () => {
    const version = task.version;
    switch(type) {
      case "create": await write({kind:"item_create",title:draft.title.trim(),description:draft.description}); break;
      case "edit": await write({kind:"item_update",item_id:item!.id,revision:item!.revision,
        ...(draft.title.trim() !== item!.title && {title:draft.title.trim()}),
        ...(draft.description !== item!.description && {description:draft.description}),
        ...(draft.status !== item!.status && {status:draft.status}),
        ...(draft.status==="cancelled" && {text:text.trim()})}); break;
      case "review": await write({kind:"task_review",item_id:item!.id,
        revision:item!.revision,approved:true,text:text.trim()}); break;
      case "transfer": {
        const result = await write({kind:"task_transfer",version,lead_session_id:target,text:text.trim()});
        if (result.handoff_sent) showToast("已变更负责会话并发送交接信");
        break;
      }
      case "close": await write({kind:"task_close",version,conclusion:text.trim()}); break;
      case "configure": await write({kind:"task_update",version,status:phase,priority,
        due_at: due === (task.due_at ? taskDate(task.due_at).replace(" ","T") : "") ? task.due_at :
          due.includes("T") ? new Date(due).toISOString() : due || null}); break;
    }
  };
  const decision = type === "review" || type === "transfer" || type === "close";
  const disabled = decision ? !text.trim() || (type==="transfer" && (!target || target===task.lead_session_id))
    : type==="configure" ? (closed && phase!=="active") || (phase==="active" && (!task.lead_session_id || task.needs_takeover))
    : !draft.title.trim() || (type==="edit" && (
      (draft.status==="cancelled" && !text.trim()) ||
      (item?.title === draft.title.trim() && item.description === draft.description && item.status === draft.status)));
  const handoff = type === "transfer" && !!task.lead_session_id;
  const title = handoff ? "交接任务" : type==="edit" && reopen ? "重新打开事项" : titles[type];
  const confirm = type === "transfer" ? handoff ? "交接并发信" : "指定并发信"
    : type === "review" ? "确认完成" : type === "close" ? "确认交付" : "保存";
  return <ActionDialog title={title} onClose={onClose}>{({busy,run,onCancel}) =>
    <form className="ui-form" onSubmit={e => { e.preventDefault(); if (!disabled) run(submit); }}>
      <fieldset className="flow-fields" disabled={busy}>
        {(type==="edit" || type==="create") && <>{field("title","事项标题",true)}{field("description","事项描述（工作要求和验收标准）")}</>}
        {type==="edit" && !reopen && <>
          <CustomSelect ariaLabel="事项状态" value={draft.status}
            options={options(itemStatus).filter(o => o.value===item?.status || o.value==="active" || o.value==="cancelled")}
            onChange={status => setDraft({...draft,status:status as FlowItem["status"]})}/>
          {draft.status==="cancelled" && <label className="field">取消原因
            <textarea rows={3} required value={text} onChange={e => setText(e.target.value)}/></label>}
        </>}
        {type==="review" && item && <>
          <b>{item.title}</b>
          {item.description && <div className="flow-wrap">{item.description}</div>}
        </>}
        {type==="transfer" && <>
          <p className="dialog-confirm-copy">
            {handoff ? "新会话将立即负责并收到交接信。" : "指定后立即向负责会话发送交接信。"}
            {closed ? "任务状态不变。" : handoff && "重新派工前，请核实原执行已停止。"}
          </p>
          <LeadPicker task={task} selected={target} select={setTarget} />
        </>}
        {type==="configure" && <>
          <CustomSelect ariaLabel="任务状态" value={phase} onChange={v => setPhase(v as Overview["status"])}
            options={options(taskStatus).filter(o => o.value===task.status || o.value==="active" || (!closed && (o.value==="cancelled" || (o.value==="paused" && task.status==="active"))))}/>
          {disabled && <span>{phase==="active" ? "请先指定有效负责会话" : "选择进行中以重新打开任务"}</span>}
          <CustomSelect ariaLabel="优先级" value={priority} onChange={v => setPriority(v as Overview["priority"])} options={options(priorityLabels)}/>
          <label className="field">截止日期<input type={due && !due.includes("T") ? "date" : "datetime-local"}
            value={due} onChange={e => setDue(e.target.value)}/></label>
        </>}
        {decision && <label className="field"><span>{type==="transfer" ? "交接说明" : type==="close" ? "交付结论与未覆盖范围" : "完成结论"}</span>
          <textarea rows={type==="transfer" ? 3 : 4} value={text} required onChange={e=>setText(e.target.value)}
            placeholder={type === "transfer" ? "写明进展与待办。说明将同步到任务记录和交接信。" : undefined} /></label>}
      </fieldset>
      <DialogActions><button type="button" className="btn" onClick={onCancel} disabled={busy}>取消</button>
        <button className="btn primary" disabled={busy || disabled}>{confirm}</button>
      </DialogActions>
    </form>}
  </ActionDialog>;
}
