import { useEffect, useState } from "react";
import { api } from "../../api";
import { ActionDialog } from "../../components/ActionDialog";
import CustomSelect from "../../components/CustomSelect";
import DialogActions from "../../components/DialogActions";
import { taskDate } from "../../taskDate";
import { unresolved, itemStatus, options, priorityLabels, taskStatus, useTaskWrite, type FlowItem, type Overview } from "./taskSpace";

export type Intent = { type: "create" | "edit" | "review" | "transfer" | "close" | "configure"; task: Overview; item?: FlowItem };
const titles = { create:"新建事项", edit:"更新事项", review:"验收成果", transfer:"指定负责会话", close:"交付任务", configure:"设置任务" };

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

// Keep the revision and the evidence the user actually inspected, even when the page refreshes.
export default function TaskAction({intent, onClose}: {intent:Intent; onClose:()=>void}) {
  const {type,task,item} = intent;
  const write = useTaskWrite(task.id);
  const [text,setText] = useState("");
  const [verdict,setVerdict] = useState("");
  const [target,setTarget] = useState({owner_agent_id:"", lead_session_id:""});
  const [phase,setPhase] = useState(task.status === "draft" && task.lead_session_id && !task.needs_takeover
    ? "active" : task.status);
  const [priority,setPriority] = useState(task.priority);
  const [due,setDue] = useState(task.due_at ? taskDate(task.due_at).replace(" ","T") : "");
  const [draft,setDraft] = useState<Omit<FlowItem,"id"|"revision"|"review">>({
    title:item?.title ?? "", description:item?.description ?? "",
    progress:item?.progress ?? "", blocker:item?.blocker ?? "", next_step:item?.next_step ?? "",
    status:item?.status==="cancelled" || item?.status==="completed" ? "active" as const : item?.status ?? "pending", result_version:item?.result_version ?? "", evidence:item?.evidence ?? "",
  });
  const liveRound = task.dispatches.some(d=>d.item_id===item?.id && unresolved(d));
  const closed = task.status==="completed" || task.status==="cancelled";
  const reopen = item && (item.status==="completed" || item.status==="cancelled");
  const field = (key:Exclude<keyof typeof draft,"status">, label:string, required=false) =>
    <label className="field"><span>{label}</span><textarea rows={key==="title" ? 1 : key==="description" ? 5 : 2} value={draft[key]} required={required}
      onChange={e => setDraft({...draft,[key]:e.target.value})}/></label>;
  const submit = async () => {
    const version = task.version;
    switch(type) {
      case "create": await write({kind:"item_create",title:draft.title.trim(),description:draft.description}); break;
      case "edit": await write({kind:"item_update",item_id:item!.id,revision:item!.revision,
        ...Object.fromEntries(Object.entries(draft).filter(([k,v]) => item![k as keyof FlowItem] !== v &&
          (k!=="result_version" && k!=="evidence" || draft.status==="review"))),
        ...(draft.status==="review" && {result_version:draft.result_version,evidence:draft.evidence}),
        ...(draft.status==="blocked" && {blocker:draft.blocker}),
        ...(draft.status==="cancelled" && {progress:draft.progress})}); break;
      case "review": await write({kind:"item_review",item_id:item!.id,revision:item!.revision,
        result_version:item!.result_version, approved:verdict==="yes",text:text.trim()}); break;
      case "transfer": await write({kind:"task_transfer",action:"force",version,lead_session_id:target.lead_session_id,...(target.owner_agent_id && {owner_agent_id:target.owner_agent_id}),text:text.trim()}); break;
      case "close": await write({kind:"task_close",version,conclusion:text.trim()}); break;
      case "configure": await write({kind:"task_update",version,status:phase,priority,
        due_at: due === (task.due_at ? taskDate(task.due_at).replace(" ","T") : "") ? task.due_at :
          due.includes("T") ? new Date(due).toISOString() : due || null}); break;
    }
  };
  const decision = type === "review" || type === "transfer" || type === "close";
  const disabled = decision ? !text.trim() || (type==="review" && !verdict) || (type==="transfer" && !target.lead_session_id)
    : type==="configure" ? (closed && phase!=="active") || (phase==="active" && (!task.lead_session_id || task.needs_takeover))
    : !draft.title.trim() || (draft.status==="review" && (liveRound || !draft.result_version.trim() || draft.result_version===item?.result_version || !draft.evidence.trim()))
      || (draft.status==="blocked" && !draft.blocker.trim())
      || (draft.status==="cancelled" && (liveRound || !draft.progress.trim())) || (reopen && draft.status!=="active");
  return <ActionDialog title={titles[type]} onClose={onClose}>{({busy,run,onCancel}) =>
    <form className="ui-form" onSubmit={e => { e.preventDefault(); if (!disabled) run(submit); }}>
      <fieldset className="flow-fields" disabled={busy}>
        {(type==="edit" || type==="create") && <>{field("title","事项标题",true)}{field("description","事项描述（工作要求和验收标准）")}</>}
        {type==="edit" && <>
          <CustomSelect ariaLabel="事项状态" value={draft.status} options={options(itemStatus).filter(o => reopen ? o.value==="active" : o.value!=="completed" && (!liveRound || !["review","cancelled"].includes(o.value)))}
            onChange={status => setDraft({...draft,status:status as FlowItem["status"],
              ...(status==="cancelled" && {progress:""}),...(status==="review" && {result_version:"",evidence:""})})}/>
          {liveRound && <p className="small muted">负责会话核实并结束本轮调度后才能提交验收或取消。</p>}
          {field("progress",draft.status==="cancelled" ? "取消原因" : "当前进展",draft.status==="cancelled")}{draft.status==="blocked" && field("blocker","受阻原因",true)}
          {field("next_step","下一步")}
          {draft.status==="review" && <>{field("result_version","新成果版本（请勿复用上次版本）",true)}{field("evidence","验收证据",true)}</>}
        </>}
        {type==="review" && item && <>
          <b>{item.title} · {item.result_version}</b>
          <div className="flow-wrap">事项描述 · {item.description || "未填写"}</div>
          <div className="flow-wrap">本次证据 · {item.evidence || "未提供"}</div>
          <CustomSelect ariaLabel="验收结果" placeholder="选择验收结果" value={verdict} onChange={setVerdict}
            options={[{value:"yes",label:"通过"},{value:"no",label:"退回修改"}]}/>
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
        {decision && <label className="field"><span>{type==="transfer" ? "指定原因" : type==="close" ? "交付结论与未覆盖范围" : "验收依据与结论"}</span>
          <textarea rows={4} value={text} required onChange={e=>setText(e.target.value)}/></label>}
      </fieldset>
      <DialogActions><button type="button" className="btn" onClick={onCancel} disabled={busy}>取消</button>
        <button className="btn primary" disabled={busy || disabled}>{type==="review" && verdict ?
          (verdict==="yes" ? "通过 " : "退回 ")+item?.result_version : type==="close" ? "确认交付" : "保存"}</button>
      </DialogActions>
    </form>}
  </ActionDialog>;
}
