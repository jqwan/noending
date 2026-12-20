import { taskDate } from "../../taskDate";
import { useEffect, useState } from "react";
import { LockedEvidence } from "./TaskDocuments";
import { api } from "../../api";
import { ActionDialog, ReadFailure } from "../../components/ActionDialog";
import CustomSelect from "../../components/CustomSelect";
import { DetailList, DetailListRow, DetailLoading } from "../../components/DetailSection";
import DialogActions from "../../components/DialogActions";
import Icon from "../../components/Icon";
import type { SessionListItem } from "../../types";
import { itemStatus, options, priorityLabels, taskStatus, useSpaceQuery, useTaskWrite, type DocumentPage, type FlowItem, type Overview } from "./taskSpace";

export const actions = {
  configure: "设置任务", decision: "记录决策", invite: "邀请接手", assign: "指定执行会话", handoff: "发起交接",
  progress: "更新进展", resume: "解除阻碍", block: "标记受阻", submit: "提交验收", review: "验收成果",
  criteria: "设置验收标准", cancel: "取消事项", reopen: "重新打开",
};
export type ActionName = keyof typeof actions;

function SessionChooser({ selected, choose }: { selected: string; choose: (id: string) => void }) {
  const [sessions, setSessions] = useState<SessionListItem[]>();
  const [search, setSearch] = useState("");
  const [error, setError] = useState("");
  const [attempt, setAttempt] = useState(0);
  useEffect(() => {
    let active = true;
    setError("");
    api.listSessions().then(s => { if (active) setSessions(s); }, e => { if (active) setError(String(e)); });
    return () => { active = false; };
  }, [attempt]);
  const query = search.trim().toLowerCase();
  const matches = sessions?.filter(s => !s.archived_at && [s.title, s.cwd, s.id, s.agent].some(v => v?.toLowerCase().includes(query)));
  return <>
    <input type="text" aria-label="搜索执行会话" value={search} onChange={e => { setSearch(e.target.value); choose(""); }}
      placeholder="搜索会话名、路径或 ID" data-dialog-autofocus />
    {error && <ReadFailure message={error} retry={() => setAttempt(n => n + 1)} />}
    {!sessions && !error && <DetailLoading>正在读取执行会话…</DetailLoading>}
    {matches && <div className="flow-session-list"><DetailList compact label="执行会话">
      {matches.slice(0, 50).map(s => <DetailListRow key={s.id} title={s.title || s.id} titleHint={s.id}
        description={[s.agent, s.cwd, s.id.slice(0,8)].filter(Boolean).join(" · ")}
        icon={<Icon name="chat" />} onOpen={() => choose(s.id)} meta={s.id === selected && <Icon name="check" />} />)}
      {!matches.length && <span className="detail-empty">没有匹配的会话</span>}
      {matches.length > 50 && <p className="small muted">已显示前 50 条，可搜索更多会话。</p>}
    </DetailList></div>}
  </>;
}

function LeadSessionPicker({taskId, selected, choose}: {taskId: string; selected: string; choose: (id: string) => void}) {
  const result = useSpaceQuery<{sessions: {id: string; label: string}[]}>(taskId, {kind:"lead_candidates"});
  if (result.error) return <ReadFailure message={result.error} retry={result.retry} />;
  if (!result.value) return <DetailLoading>正在读取负责会话…</DetailLoading>;
  return <div className="field">
    <span>负责会话</span>
    <CustomSelect ariaLabel="负责会话" value={selected} onChange={choose} placeholder="原会话已失效"
      options={[{value:"", label:"不指定负责会话"}, ...result.value.sessions.map(s => ({
        value:s.id, label:s.label,
      }))]} />
    <span className="small muted">仅列出有管理权限的会话。接手、受阻、恢复和待验收时通知此会话。</span>
  </div>;
}

function EvidencePicker({ taskId, select }: { taskId: string; select: (ref: {document_id: string; document_version: number} | undefined) => void }) {
  const [search, setSearch] = useState("");
  const [selected, setSelected] = useState("");
  const page = useSpaceQuery<DocumentPage>(taskId, {kind: "documents", search: search.trim()});
  if (page.error) return <ReadFailure message={page.error} retry={page.retry} />;
  return <>
    {(page.value?.more || search) && <input type="text" aria-label="搜索证据文档" placeholder="按标题或正文搜索文档" value={search}
      onChange={e => { setSearch(e.target.value); setSelected(""); select(undefined); }} />}
    {!!page.value?.items.length && <CustomSelect ariaLabel="证据文档" value={selected} onChange={id => {
      const doc = page.value?.items.find(d => d.id === id);
      setSelected(id);
      select(doc && {document_id: doc.id, document_version: doc.version});
    }} options={[{ value: "", label: "附上文档版本（可选）" }, ...page.value.items.map(d => ({ value: d.id, label: d.title + " · v" + d.version }))]} />}
  </>;
}

function localDateInput(value: string | null) {
  if (!value) return "";
  if (value.length === 10) return value + "T00:00";
  const date = new Date(value);
  return new Date(date.getTime() - date.getTimezoneOffset() * 60000).toISOString().slice(0,16);
}

export default function TaskAction({ kind, item, task, onClose, citation }: {
  citation?: {room_id:string; message_seq:number}; kind: ActionName; item?: FlowItem; task: Overview; onClose: () => void;
}) {
  const write = useTaskWrite(task.task_id);
  const [status, setStatus] = useState<string>(task.status);
  const [priority, setPriority] = useState<string>(task.priority);
  const [due, setDue] = useState(localDateInput(task.due_at));
  const [criteria, setCriteria] = useState(item?.criteria ?? task.criteria);
  const [target, setTarget] = useState("");
  const originalLead = task.lead_unavailable ? "stale" : task.lead_session_id ?? "";
  const [lead, setLead] = useState(originalLead);
  const [text, setText] = useState("");
  const [next, setNext] = useState(kind === "progress" ? item?.next_step ?? "" : "");
  const [version, setVersion] = useState("");
  const [approved, setApproved] = useState<boolean>();
  const [showEvidence, setShowEvidence] = useState(false);
  const submission = item?.submission?.data;
  const [evidence, setEvidence] = useState("");
  const [doc, setDoc] = useState<{document_id: string; document_version: number}>();
  const [remaining, setRemaining] = useState("");
  const assigning = ["invite","assign","handoff"].includes(kind);
  const needsText = ["decision","handoff","progress","block","submit","review","cancel","reopen"].includes(kind) || (kind === "configure" && status === "cancelled" && task.status !== "cancelled");
  const payload = () => {
    switch (kind) {
      case "decision": return citation;
      case "configure": return {
        ...(lead !== originalLead && {lead_session_id: lead || null}),
        ...(status !== task.status && {status}),
        ...(priority !== task.priority && {priority}),
        ...(criteria !== task.criteria && {criteria}),
        ...(due !== localDateInput(task.due_at) && {due_at: due ? new Date(due).toISOString() : null}),
      };
      case "criteria": return {criteria};
      case "assign": case "handoff": case "invite": return {target_id: target === "unassign" ? null : target, executor_id: item!.executor_id, assignment_version: item!.assignment_version};
      case "progress": case "block": return {next_step: next.trim()};
      case "submit": return {version: version.trim(), evidence, ...doc};
      case "review": return {submission_id: item!.submission!.id, approved, remaining, evidence, ...doc};
      default: return {};
    }
  };
  const unchanged = kind === "configure" && status === task.status && priority === task.priority
    && lead === originalLead && criteria === task.criteria && due === localDateInput(task.due_at);
  const labels: Partial<Record<ActionName,string>> = {
    decision: citation ? "引用协作消息 #" + citation.message_seq + "，记录决定与依据" : "决定与依据", progress: "当前进展", block: "阻碍原因",
    reopen: "重新打开的原因和下一步", handoff: "已完成内容、待验证范围及下一步", submit: "交付说明", review: "验收范围与结论", cancel: "取消原因",
  };
  return <ActionDialog wide={kind === "review"} title={actions[kind]} onClose={onClose}>{({busy, run, onCancel}) =>
    <form className="ui-form" onSubmit={e => {
      e.preventDefault();
      if (unchanged || (assigning && !target) || (kind === "review" && approved === undefined)) return;
      run(async () => {
        await write({kind, ...(item && {item_id:item.id, ...(!assigning && kind !== "decision" && {revision:item.revision})}), ...payload(), ...(text.trim() && {text:text.trim()})});
      });
    }}>
      {item && <strong className="flow-wrap">{item.title}</strong>}
      <fieldset disabled={busy} className="flow-fields">
        {kind === "configure" && <>
          <div className="flow-pair">
            <div className="field"><span>任务状态</span><CustomSelect ariaLabel="任务状态" options={options(taskStatus)} value={status} onChange={setStatus} /></div>
            <div className="field"><span>优先级</span><CustomSelect ariaLabel="优先级" options={options(priorityLabels)} value={priority} onChange={setPriority} /></div>
          </div>
          <LeadSessionPicker taskId={task.task_id} selected={lead} choose={setLead}/>
          <label className="field"><span>截止时间（本地）</span><input className="input" type="datetime-local" value={due} onChange={e => setDue(e.target.value)} /></label>
        </>}
        {(kind === "configure" || kind === "criteria") && <label className="field"><span>验收标准</span>
          <textarea rows={3} value={criteria} onChange={e => setCriteria(e.target.value)} /></label>}
        {assigning && <><SessionChooser selected={target} choose={setTarget}/>
          {kind === "assign" && (item?.executor_id || item?.invitee_id) && <label className="flow-link"><input type="checkbox" checked={target === "unassign"} onChange={e => setTarget(e.target.checked ? "unassign" : "")}/>清空分工并撤回邀请</label>}
          <span className="small muted">{kind === "assign" ? "保存后立即变更分工。" : "对方确认接手后，分工才会变更。"}</span></>}
        {kind === "submit" && <label className="field"><span>交付版本</span>
          <input type="text" required value={version} placeholder="提交号、构建号或成果版本" onChange={e => setVersion(e.target.value)} /></label>}
        {kind === "review" && submission && <>
          <div className="flow-result">
            <b>本次提交 · {submission.version}</b>
            <div className="flow-wrap">{submission.text}</div>
            {(task.criteria || item?.criteria) && <div className="flow-wrap"><b>验收标准</b>
              {task.criteria && <div>任务 · {task.criteria}</div>}
              {item?.criteria && <div>事项 · {item.criteria}</div>}
            </div>}
            {submission.evidence && <div className="flow-wrap">提交证据 · {submission.evidence}</div>}
            {submission.document_id && submission.document_version && <>
              <button type="button" className="btn small" aria-expanded={showEvidence}
                onClick={() => setShowEvidence(v => !v)}><Icon name="file"/>
                {showEvidence ? "收起证据" : "查看证据"} v{submission.document_version}
              </button>
              {showEvidence && <LockedEvidence taskId={task.task_id} id={submission.document_id} version={submission.document_version}/>}
            </>}
          </div>
          {item?.review && <details><summary>上次验收 · {item.review.data.version} · {item.review.data.approved ? "通过" : "退回"}</summary>
            <div className="flow-wrap">{item.review.data.text}</div><div className="flow-wrap">{item.review.data.remaining}</div>
          </details>}
          <div className="flow-buttons" role="group" aria-label="验收结果">
            {[true,false].map(v => <button type="button" key={String(v)} aria-pressed={approved === v}
              className={"btn " + (approved === v ? "primary" : "")}
              onClick={() => setApproved(v)}>{v ? "通过" : "退回"} {submission.version}</button>)}
          </div>
        </>}
        {kind !== "criteria" && <label className="field"><span>{labels[kind] || (needsText ? "取消原因" : "备注（可选）")}</span>
          <textarea rows={3} required={needsText} value={text} onChange={e => setText(e.target.value)} /></label>}
        {(kind === "progress" || kind === "block") && <label className="field"><span>{kind === "block" ? "恢复条件" : "下一步"}</span>
          <input type="text" required={kind === "block"} value={next} onChange={e => setNext(e.target.value)} /></label>}
        {kind === "review" && <label className="field"><span>待复测或未覆盖范围</span>
          <input type="text" value={remaining} onChange={e => setRemaining(e.target.value)} /></label>}
        {(kind === "review" || kind === "submit") && <>
          <label className="field"><span>证据</span><textarea rows={2} value={evidence} onChange={e => setEvidence(e.target.value)} /></label>
          <EvidencePicker taskId={task.task_id} select={setDoc}/>
        </>}
      </fieldset>
      <DialogActions>
        <button type="button" className="btn" disabled={busy} onClick={onCancel}>取消</button>
        <button className="btn primary" disabled={busy || unchanged || (kind === "review" && approved === undefined) || (assigning && !target) || (needsText && !text.trim())}>{busy ? "保存中…" : "保存"}</button>
      </DialogActions>
    </form>}
  </ActionDialog>;
}

const kindNames: Record<string, string> = {...actions, task_create:"新建任务",task_update:"编辑任务",task_archive:"归档任务",task_restore:"取消归档",task_projects:"关联项目",decline:"婉拒邀请",assign:"指定执行会话", claim:"确认接手", pin:"调整置顶", note:"补充进展", save_document:"保存文档", restore_document:"恢复文档", create:"新建事项", update:"编辑事项", delete:"删除事项"};
export function Activities({ task, itemId, openDoc }: {task: Overview; itemId?: string; openDoc: (id: string, version?: number) => void}) {
  const [pages, setPages] = useState<import("./taskSpace").Activity[]>([]);
  const last = pages[pages.length-1];
  const result = useSpaceQuery<{activities: import("./taskSpace").Activity[]; has_more: boolean}>(
    task.task_id, {kind:"history", item_id:itemId, before:last?.id, limit:20}, task.updated_at);
  if (result.error) return <ReadFailure message={result.error} retry={result.retry} />;
  const list = [...pages, ...(result.value?.activities ?? [])];
  return <>
    {last && <button className="btn small ghost" onClick={() => setPages([])}>返回最新</button>}
    {!result.value && <DetailLoading>正在读取活动…</DetailLoading>}
    {result.value && !list.length && <span className="detail-empty">暂无活动</span>}
    <ol className="flow-log">
      {list.map(a => {
        const d = a.data;
        const title = !itemId && task.items.find(i => i.id === a.item_id)?.title;
        return <li key={a.id}>
          <div className="flow-meta"><b>{kindNames[a.kind] ?? a.kind}</b>
            {title && <span>{title}</span>}<span>{a.session_name || a.session_id || "用户"}</span><time>{taskDate(a.created_at)}</time>
          </div>
          <div className="flow-wrap">{[
            d.status && (a.item_id ? itemStatus[d.status as keyof typeof itemStatus] : taskStatus[d.status]), d.message_seq && "协作消息 #" + d.message_seq, d.title, d.version && "版本 " + d.version,
            d.approved != null && (d.approved ? "通过" : "退回"), d.text, d.criteria, d.next_step, d.remaining, d.evidence,
            d.previous_executor_id && "原执行会话 " + d.previous_executor_id,
            d.target_id && "接收会话 " + d.target_id,
            d.lead_session_id === null ? "清空负责会话" : d.lead_session_id && "负责会话 " + d.lead_session_id,
            d.priority && priorityLabels[d.priority] + "优先级",
            d.due_at && "截止 " + taskDate(d.due_at), d.pinned != null && (d.pinned ? "已置顶" : "已取消置顶"),
          ].filter(Boolean).join(" · ")}</div>
          {d.document_id && <button className="btn small ghost" onClick={() => openDoc(d.document_id!,d.document_version ?? Number(d.version))}><Icon name="file" />查看文档 v{d.document_version ?? d.version}</button>}
        </li>;
      })}
    </ol>
    {result.value?.has_more && <button className="btn small" onClick={() => setPages(list)}>更早活动</button>}
  </>;
}
