import { useEffect, useState } from "react";
import { api } from "../../api";
import { ActionDialog } from "../../components/ActionDialog";
import CustomSelect from "../../components/CustomSelect";
import DialogActions from "../../components/DialogActions";
import { taskDate } from "../../taskDate";
import { itemStatus, options, priorityLabels, taskStatus, useTaskWrite, type FlowItem, type Overview } from "./taskSpace";

export type Intent = { type: "create" | "edit" | "review" | "transfer" | "close" | "configure"; task: Overview; item?: FlowItem };
const titles = { create:"新建事项", edit:"更新事项", review:"完成自办事项", transfer:"指定负责会话", close:"交付任务", configure:"设置任务" };

function LeadPicker({task,select}: {task: Overview; select:(agent:string, session:string)=>void}) {
  const [rows,setRows] = useState<{agent:string; session:string; label:string}[]>();
  const [error,setError] = useState("");
  const [selected,setSelected] = useState("");
  useEffect(() => {
    let live = true;
    Promise.all([api.listAgentBoardProfiles(), api.listProjectCards(), api.listSessions()]).then(([agents,projects,sessions]) => {
      if (!live) return;
      const linked = new Set(task.projects.map(p=>p.id));
      const names = new Map(projects.filter(p=>p.visibility==="normal").map(p=>[p.id,p]));
      const profiles = new Map(agents.map(a=>[a.project_id,a.id]));
      setRows(sessions.flatMap(s => {
        if (s.archived_at || !s.project_id) return [];
        const project = names.get(s.project_id);
        const agent = profiles.get(s.project_id);
        if (!project || (!agent && (project.is_agent || !linked.has(project.id)))) return [];
        return [{agent:agent ?? "",session:s.id,label:[project.name,s.title || "未命名会话",s.agent,s.id].join(" · ")}];
      }));
    }, e => { if (live) setError(String(e)); });
    return () => { live = false; };
  }, [task.projects]);
  if (error) return <p role="alert">{error}</p>;
  if (!rows?.length) return <p>{rows ? "暂无可用会话，请先关联项目或新建智能体会话" : "正在读取会话…"}</p>;
  return <CustomSelect ariaLabel="负责会话" value={selected} placeholder="选择关联项目会话或智能体会话"
    options={rows.map(r => ({value:r.session,label:r.label}))} onChange={id => {
      const row = rows.find(r => r.session === id);
      if (row) { setSelected(id); select(row.agent,id); }
    }}/>;
}

// Keep the inspected revision fixed across polling refreshes.
export default function TaskAction({intent, onClose}: {intent:Intent; onClose:()=>void}) {
  const {type,task,item} = intent;
  const write = useTaskWrite(task.id);
  const [text,setText] = useState("");
  const [target,setTarget] = useState({owner_agent_id:"", lead_session_id:""});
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
      case "transfer": await write({kind:"task_transfer",action:"force",version,lead_session_id:target.lead_session_id,...(target.owner_agent_id && {owner_agent_id:target.owner_agent_id}),text:text.trim()}); break;
      case "close": await write({kind:"task_close",version,conclusion:text.trim()}); break;
      case "configure": await write({kind:"task_update",version,status:phase,priority,
        due_at: due === (task.due_at ? taskDate(task.due_at).replace(" ","T") : "") ? task.due_at :
          due.includes("T") ? new Date(due).toISOString() : due || null}); break;
    }
  };
  const decision = type === "review" || type === "transfer" || type === "close";
  const disabled = decision ? !text.trim() || (type==="transfer" && !target.lead_session_id)
    : type==="configure" ? (closed && phase!=="active") || (phase==="active" && (!task.lead_session_id || task.needs_takeover))
    : !draft.title.trim() || (type==="edit" && (
      (draft.status==="cancelled" && !text.trim()) ||
      (item?.title === draft.title.trim() && item.description === draft.description && item.status === draft.status)));
  const title = type==="edit" && reopen ? "重新打开事项" : titles[type];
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
        {type==="transfer" && <><p>指定后由所选会话负责，原会话不再管理此任务。</p>
          <LeadPicker task={task} select={(owner_agent_id,lead_session_id) => setTarget({owner_agent_id,lead_session_id})}/></>}
        {type==="configure" && <>
          <CustomSelect ariaLabel="任务状态" value={phase} onChange={v => setPhase(v as Overview["status"])}
            options={options(taskStatus).filter(o => o.value===task.status || o.value==="active" || (!closed && (o.value==="cancelled" || (o.value==="paused" && task.status==="active"))))}/>
          {disabled && <span>{phase==="active" ? "请先指定有效负责会话" : "选择进行中以重新打开任务"}</span>}
          <CustomSelect ariaLabel="优先级" value={priority} onChange={v => setPriority(v as Overview["priority"])} options={options(priorityLabels)}/>
          <label className="field">截止日期<input type={due && !due.includes("T") ? "date" : "datetime-local"}
            value={due} onChange={e => setDue(e.target.value)}/></label>
        </>}
        {decision && <label className="field"><span>{type==="transfer" ? "指定原因" : type==="close" ? "交付结论与未覆盖范围" : "完成结论"}</span>
          <textarea rows={4} value={text} required onChange={e=>setText(e.target.value)}/></label>}
      </fieldset>
      <DialogActions><button type="button" className="btn" onClick={onCancel} disabled={busy}>取消</button>
        <button className="btn primary" disabled={busy || disabled}>{type==="review" ? "确认完成" : type==="close" ? "确认交付" : "保存"}</button>
      </DialogActions>
    </form>}
  </ActionDialog>;
}
