import MailId from "../components/MailId";
import TaskProgress from "../features/workstreams/TaskProgress";
import {attention,needsStopCheck,itemRows,itemStatus,taskStatus,dispatchStatus,reviewText} from "../taskLabels";
import { taskDate } from "../taskDate";
import { createPortal } from "react-dom";
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, type ReactNode } from "react";
import BrandLockup from "../components/BrandLockup";
import Icon, { type IconName } from "../components/Icon";
import Notice from "../components/Notice";
import EmptyState from "../components/EmptyState";
import TerminalMessageActions from "../components/TerminalMessageActions";
import type { TerminalMessageDelivery } from "../types";
import { remoteOrigin } from "../features/sessions/mailboxOrigin";
import { mobileApi } from "./api";
import { MobileError, type Agent, type Letter, type MobileApi, type ObjectKind, type Session, type Status, type Task } from "./contracts";
import History, { dateLabel, sessionTimeLabel } from "./History";
import { useConnection } from "./useConnection";
import { useRead } from "./hooks";
import { clearIntent, useIntent } from "./intent";

import type { Connection, Destination as Route } from "../features/workspaces/clients";
import ProjectBrowser from "./ProjectBrowser";

export interface WorkspaceMemory {
  route?: Route;
  grant?: string;
  intentKey?: string;
  sent: Map<string, string>;
  drafts: Map<string, string>;
  positions: Map<string, number>;
  pages: Map<string, NonNullable<Route["entry"]>>;
  readings: Map<string, { page: import("./contracts").HistoryPage; top?: number }>;
  browsing: Map<string, import("./contracts").FileRequest>;
}
export const createMemory = (): WorkspaceMemory => ({ sent: new Map(), drafts: new Map(), positions: new Map(), pages: new Map(), readings: new Map(), browsing: new Map() });
const tabs: { kind: ObjectKind; label: string; icon: IconName }[] = [
  { kind: "session", label: "会话", icon: "chat" }, { kind: "agent", label: "智能体", icon: "agent" },
  { kind: "project", label: "项目", icon: "project" }, { kind: "task", label: "任务", icon: "tasks" },
];
export function resetMemory(memory: WorkspaceMemory, scope?: string) {
  clearIntent(memory.intentKey ?? scope);
  delete memory.route;
  delete memory.grant;
  delete memory.intentKey;
  memory.drafts.clear();
  memory.sent.clear();
  memory.positions.clear();
  memory.pages.clear();
  memory.readings.clear();
  memory.browsing.clear();
}

type ViewProps = { selected?: string; api: MobileApi; epoch: number; onError: (e: unknown) => void; online: boolean };
function activityLabel(session: Session) {
  if (session.archived_at) return "已归档";
  if (!session.live) return "未运行";
  const labels: Record<string, string> = { unknown: "状态未知", idle: "空闲", working: "工作中", waiting: "等待桌面确认", completed: "本轮结束", failed: "运行失败", interrupted: "已中断" };
  return labels[session.activity?.state ?? "unknown"] ?? "状态未知";
}
function sessionTitle(session: Session) { return session.title?.trim() || "未命名会话"; }
function NoticeError({ error }: { error: string }) { return error ? <Notice>{error}</Notice> : null; }
function Loading({ loaded, error, empty }: { loaded: boolean; error: string; empty?: boolean }) {
  return <><NoticeError error={error} />{!loaded && !error && <p className="mobile-placeholder" role="status" data-mobile-loading>正在读取…</p>}
    {loaded && empty && <EmptyState title="暂无内容" />}</>;
}
function Row({ title, subtitle, badge, icon, onClick, current }: { current?: boolean; title: string; subtitle?: string; badge?: string; icon: IconName; onClick: () => void }) {
  return <button className="mobile-row" aria-current={current ? "page" : undefined} onClick={onClick}>
    <span className="mobile-row-icon"><Icon name={icon} /></span>
    <span className="mobile-row-text"><strong>{title}</strong>{subtitle && <span className="muted">{subtitle}</span>}</span>
    {badge && <span className="badge">{badge}</span>}<Icon name="chevronRight" />
  </button>;
}
function SessionRows({ sessions, open, selected }: { selected?: string; sessions: Session[]; open: (route: Route) => void }) {
  return <>{sessions.map(s => <Row key={s.id} current={selected === s.id} icon="chat" title={sessionTitle(s)} subtitle={[s.agent, sessionTimeLabel(s.last_activity_at)].filter(Boolean).join(" · ")}
    badge={activityLabel(s)} onClick={() => open({ kind: "session", id: s.id, title: sessionTitle(s) })} />)}</>;
}
function Search({ label, value, onChange }: { label: string; value: string; onChange: (value: string) => void }) {
  return <div className="mobile-search">
    <Icon name="search" />
    <input type="search" autoComplete="off" aria-label={label} placeholder={label} value={value} onChange={e => onChange(e.target.value)} />
  </div>;
}
type SearchableList = ViewProps & { query: string; setQuery: (value: string) => void; open: (route: Route) => void };
function Sessions({ selected, api, epoch, onError, open, query, setQuery }: SearchableList) {
  const { data, error } = useRead(() => api.sessions(), epoch, onError);
  const search = query.trim().toLowerCase();
  const sessions = data?.filter(item => `${sessionTitle(item)} ${item.agent}`.toLowerCase().includes(search)) ?? [];
  return <>
    <Search label="搜索会话" value={query} onChange={setQuery} />
    <Loading loaded={!!data} error={error} empty={!data?.length} />
    {!!data?.length && !sessions.length && <EmptyState title="未找到匹配的会话" />}
    <SessionRows selected={selected} sessions={sessions} open={open} />
    {data && data.length >= 100 && <p className="muted small">这里显示最近 100 个会话，更早的会话可从相关项目查找。</p>}
  </>;
}
function Agents({ selected, api, epoch, onError, open, query, setQuery }: SearchableList) {
  const { data, error } = useRead(api.agents, epoch, onError);
  const search = query.trim().toLowerCase();
  const agents = data?.filter(item => item.name.toLowerCase().includes(search)) ?? [];
  return <>
    <Search label="搜索智能体" value={query} onChange={setQuery} />
    <Loading loaded={!!data} error={error} empty={!data?.length} />
    {!!data?.length && !agents.length && <EmptyState title="未找到匹配的智能体" />}
    {agents.map(a => <Row key={a.id} current={selected === a.id} icon="agent" title={a.name} subtitle={a.specialty ?? undefined} onClick={() => open({ kind: "agent", id: a.id, title: a.name })} />)}
  </>;
}
function Projects({ selected, api, epoch, onError, open }: ViewProps & { open: (route: Route) => void }) {
  const { data, error } = useRead(api.projects, epoch, onError);
  return <><Loading loaded={!!data} error={error} empty={!data?.length} />
    {data?.map(p => <Row key={p.id} current={selected === p.id} icon="project" title={p.name} onClick={() => open({ kind: "project", id: p.id, title: p.name })} />)}</>;
}
function Tasks({ selected, api, epoch, onError, open }: ViewProps & { open: (route: Route) => void }) {
  const { data, error } = useRead(() => api.tasks(), epoch, onError);
  const [filter,setFilter] = useState("");
  const shown = data?.filter(t => !filter || (filter==="attention" ? attention(t.counts).length > 0 : filter==="unowned" ? !t.owner_agent_id :
    filter==="blocked" || filter==="review" ? !!t.counts?.[filter] : t.status===filter));
  return <><Loading loaded={!!data} error={error} empty={!data?.length} />
    {!!data?.length && <div className="mobile-segment mobile-task-filters" role="group" aria-label="筛选任务">
      {[["","全部"],["attention","需关注"],["blocked","受阻"],["review","待验收"],["unowned","无负责人"]].map(([key,label])=>
        <button className="btn ghost small" key={key} aria-pressed={filter===key} onClick={()=>setFilter(key)}>{label}</button>)}
    </div>}
    {!!data?.length && !shown?.length && <EmptyState title="没有符合条件的任务"/>}
    {shown?.map(t => <Row key={t.id} current={selected === t.id} icon="tasks" title={t.title} subtitle={taskCaption(t)} onClick={() => open({ kind: "task", id: t.id, title: t.title })} />)}</>;
}
function ProjectDetail({ api, id, epoch, onError, open, memory, files }: ViewProps & { memory: WorkspaceMemory; files?: boolean; id: string; open: (route: Route) => void }) {
  const { data, error } = useRead(async () => {
    const [project, sessions, tasks] = await Promise.all([api.project(id), api.sessions(id), api.tasks(id)]);
    return { project, sessions, tasks };
  }, epoch, onError);
  return <><Loading loaded={!!data} error={error} />
    {data && <><h2 className="mobile-detail-heading">{data.project.name}</h2>
      {files && api.files && <ProjectBrowser id={id} load={api.files} onError={onError} memory={memory.browsing} />}
      <h3>项目会话</h3>
      <SessionRows sessions={data.sessions} open={open} />
      {!data.sessions.length && <EmptyState title="暂无关联会话" />}
      <h3>项目任务</h3>
      {data.tasks.map(t => <Row key={t.id} icon="tasks" title={t.title} subtitle={taskCaption(t)} onClick={() => open({ kind: "task", id: t.id, title: t.title })} />)}
      {!data.tasks.length && <EmptyState title="暂无关联任务" />}
    </>}
  </>;
}
function taskCaption(flow: Task) {
  if (!flow.counts) return flow.description;
  const { total, completed } = flow.counts;
  return [flow.owner_name || "无负责人", flow.status && taskStatus[flow.status], total && `${completed}/${total} 完成`, ...attention(flow.counts)]
    .filter(Boolean).join(" · ");
}

function DocumentBody({ api, task, id, version, onError }: Pick<ViewProps, "api" | "onError"> & { task: string; id: string; version: number }) {
  const { data, error } = useRead(() => api.taskDocument!(task, id, version), version, onError);
  return <><Loading loaded={!!data} error={error} />{data && <article className="mobile-document">{data.body || "暂无正文"}</article>}</>;
}

function TaskDetail({ api, id, epoch, onError }: ViewProps & { id: string }) {
  const { data, error } = useRead(() => api.task(id), epoch, onError);
  const [filter, setFilter] = useState("");
  const [opened, setOpened] = useState("");
  if (!data || error) return <Loading loaded={false} error={error} />;
  const rows = itemRows(data.items, data.dispatches);
  const focused = rows.filter(row => row.flags.length);
  const shown = filter === "attention" ? focused : rows.filter(row => !filter || row.item.status === filter);
  return <>
    <h2 className="mobile-detail-heading">{data.title}</h2>
    {data.status && <p className="mobile-list-caption">{[taskStatus[data.status], data.owner_name || "无负责人",
      data.priority === "urgent" ? "紧急" : data.priority === "high" ? "高优先级" : "",
      data.due_at && `截止 ${taskDate(data.due_at)}`].filter(Boolean).join(" · ")}</p>}
    <TaskProgress counts={data.counts} />
    {data.goal && <p className="mobile-document">{data.goal}</p>}
    {data.conclusion && <p className="mobile-document">交付结论 · {data.conclusion}</p>}
    <details className="mobile-document"><summary>说明与验收标准</summary>
      {data.lead_session_id && <p>负责会话 · {data.lead_session_id}</p>}
      {data.description}{data.scope && <p>范围 · {data.scope}</p>}{data.criteria && <p>验收标准 · {data.criteria}</p>}
    </details>
    {!data.counts && <h3>任务事项 · {data.items.length}</h3>}
    {data.counts && <div className="mobile-segment mobile-task-filters" role="group" aria-label="筛选事项">
      {([["", "全部", data.counts.total], ["attention", "需关注", focused.length], ["blocked", "受阻", data.counts.blocked], ["review", "待验收", data.counts.review]] as const)
        .map(([key, name, count]) => <button className="btn ghost small" key={key} aria-pressed={filter === key} onClick={() => setFilter(key)}>{name} {count}</button>)}
    </div>}
    {shown.map(({item,history,flags}) => <article className="mobile-document mobile-task-item" key={item.id}>
      <div className="mobile-task-title"><strong>{item.title}</strong>
        <span>{[...new Set([...flags, item.status && itemStatus[item.status]])].filter(Boolean).join(" · ")}</span></div>
      {item.blocker && <p>阻碍 · {item.blocker}</p>}
      {item.progress && <p>{item.progress}</p>}
      {item.next_step && <p>下一步 · {item.next_step}</p>}
      {item.result_version && <p>交付版本 · {item.result_version}</p>}
      {history.some(needsStopCheck) &&
        <p><strong>指令已失效，请核实原执行已停止后再改派。</strong></p>}
      <details><summary>成果与调度</summary>
      {item.evidence && <p>证据 · {item.evidence}</p>}
      {item.review && <p>验收 · {reviewText(item.review)}</p>}
      {history.map(d=><p key={d.id}>第 {d.round} 轮 · {dispatchStatus(d)} · {d.target_session_id}</p>)}
      {item.description && <p>{item.description}</p>}
      {item.criteria && <p>验收标准 · {item.criteria}</p>}
      </details>
    </article>)}
    {!shown.length && <EmptyState title={filter ? "没有符合条件的事项" : "暂无事项"} />}
    {api.taskDocument && !!data.documents?.length && <>
      <h3>共享文档 · {data.documents.length}</h3>
      {data.documents.map(doc => <div className="mobile-task-doc" key={doc.id}>
        <button className="btn small" aria-expanded={doc.id === opened} onClick={() => setOpened(doc.id === opened ? "" : doc.id)}>
          <span>{doc.title}</span><span className="muted">第 {doc.version} 版</span>
          <Icon name={doc.id === opened ? "chevronDown" : "chevronRight"} />
        </button>
        {doc.id === opened && <DocumentBody key={doc.id + ":" + doc.version} api={api} task={id} id={doc.id} version={doc.version} onError={onError} />}
      </div>)}
    </>}
  </>;
}
function Mailbox({ api, id, epoch, onError, online }: ViewProps & { id: string }) {
  // Re-read the visible window from the newest page on every invalidation.
  // This keeps earlier read_at edits current and avoids gaps when many new
  // letters arrive while offline. Never continue from a stale cursor.
  const [depth, setDepth] = useState(1);
  const { data, error } = useRead(async () => {
    const rows = new Map<string, Letter>();
    let page = await api.mailbox(id);
    const unread = page.unread;
    page.items.forEach(letter => rows.set(letter.id, letter));
    let pages = 1;
    while (pages < depth && page.next_cursor !== null) {
      page = await api.mailbox(id, page.next_cursor);
      page.items.forEach(letter => rows.set(letter.id, letter));
      pages++;
    }
    return { items: [...rows.values()], unread, pages, next: page.next_cursor };
  }, epoch + depth, onError);
  const letters = data?.items ?? [];
  const next = data?.next;
  const loading = data !== undefined && data.pages < depth && next != null;
  return <div className="mobile-mailbox" tabIndex={0} aria-label="来信列表">
    <p className="mobile-list-caption">浏览来信不会将其标记为智能体已查阅。</p>
    <Loading loaded={!!data} error={error} />
    {data && !letters.length && <EmptyState title="暂无来信" />}
    {!!data?.unread && <p className="mobile-list-caption">{data.unread} 封待查阅</p>}
    {letters.map(letter => <article className="mobile-document" key={letter.id}>
      <div className="mobile-message-meta"><strong>{letter.remote_contact?.personal && remoteOrigin(letter) === "远程会话"
          ? letter.remote_contact.agent_name || letter.remote_contact.title
          : remoteOrigin(letter) ?? (letter.origin==="user" ? "用户" : letter.origin==="local" ? "会话" : "未知来源")}来信</strong>
        <MailId id={letter.id}/>
        {letter.dispatch_answered && <span>已反馈</span>}
        {letter.read_at ? <span>已查阅</span> : !letter.dispatch_answered && <span>未查阅</span>}
      </div>
      {letter.dispatch_id && <span className="badge">{letter.reply_to ? "工作回信" : "工作指令"}</span>}
      <p className="mobile-message-content">{letter.body}</p><div className="small muted">{dateLabel(letter.created_at)}</div>
    </article>)}
    {next != null && <button className="btn mobile-older" disabled={!online || loading} onClick={() => setDepth(n => n + 1)}>{loading ? "读取中…" : "更早的来信"}</button>}
  </div>;
}
function Composer({ disabled, onSend, completed, mode, hidden, drafts, draftKey, sent }: {
  sent: Map<string, string>;
  drafts: Map<string, string>;
  draftKey: string;
  disabled: boolean;
  onSend: (text: string, delivery: TerminalMessageDelivery) => boolean;
  completed?: string;
  mode: "mail" | "message";
  hidden: boolean;
}) {
  const [text, setText] = useState(() => drafts.get(draftKey) ?? "");
  useEffect(() => {
    if (text) drafts.set(draftKey, text);
    else drafts.delete(draftKey);
  }, [drafts, draftKey, text]);
  const [delivery, setDelivery] = useState<TerminalMessageDelivery>("queue");
  const input = useRef<HTMLTextAreaElement>(null);

  const priorCompletion = useRef(completed);
  useEffect(() => {
    if (completed && completed !== priorCompletion.current) {
      if (text === sent.get(draftKey)) setText("");
      sent.delete(draftKey);
    }
    priorCompletion.current = completed;
  }, [completed, text, sent, draftKey]);
  useLayoutEffect(() => {
    // Fallback for mobile browsers without field-sizing. CSS caps the height.
    const field = input.current;
    if (hidden || !field?.clientWidth || window.CSS?.supports?.("field-sizing", "content")) return;
    field.style.height = "auto";
    field.style.height = `${field.scrollHeight + field.offsetHeight - field.clientHeight}px`;
  }, [text, hidden]);
  const oversize = new TextEncoder().encode(text).length > 16384;
  const mail = mode === "mail";
  return <form hidden={hidden} autoComplete="off" className={mail ? "mobile-composer" : "terminal-message-composer"} onSubmit={e => {
    e.preventDefault();
    if (!hidden && text.trim() && !disabled && !oversize && onSend(text, delivery)) {
      sent.set(draftKey, text);
    }
  }}>
    <label className="mobile-sr-only" htmlFor={`mobile-composer-${mode}`}>{mail ? "信件正文" : "消息内容"}</label>
    <textarea ref={input} id={`mobile-composer-${mode}`} rows={1} autoComplete="off" placeholder={mail ? "给当前会话写信…" : "给终端发消息…"} value={text} onChange={e => setText(e.target.value)} />
    {mail ? <button className="btn accent" type="submit" disabled={disabled || oversize || !text.trim()}><Icon name="send" />发信</button> :
      <TerminalMessageActions delivery={delivery} onDeliveryChange={setDelivery}
        disableMode={disabled} disableSend={disabled || oversize || !text.trim()} manualInput />}
    {oversize && <p className="danger small" role="alert">{mail ? "来信" : "消息"}不得超过 16 KiB，请缩短正文。</p>}
  </form>;
}
type Intents = ReturnType<typeof useIntent>;
function SessionDetail({ api, id, epoch, onError, online, intents, memory }: ViewProps & { id: string; intents: Intents; memory: WorkspaceMemory }) {
  const { data: session, error } = useRead(() => api.session(id), epoch, onError);
  const [tab, setTab] = useState<"history" | "mailbox">("history");
  const [writing, setWriting] = useState(false);
  const mailCompleted = intents.completed?.target === id && intents.completed.action === "send" ? intents.completed.request_id : undefined;
  const priorMail = useRef(mailCompleted);
  useEffect(() => { if (mailCompleted && mailCompleted !== priorMail.current) setWriting(false); priorMail.current = mailCompleted; }, [mailCompleted]);
  const writingMail = tab === "mailbox" && writing;
  const locked = !online || !session || !!session.archived_at || !!intents.record;
  const navigation = <div className="mobile-segment" role="group" aria-label="会话内容">
    {(["history", "mailbox"] as const).map(key => {
      const label = key === "history" ? "历史消息" : "信箱";
      return <button key={key} className="btn ghost" aria-pressed={tab === key}
        aria-label={label} title={label} onClick={() => setTab(key)}>
        <Icon name={key === "history" ? "chatLines" : "inbox"} />{label}
      </button>;
    })}
  </div>;
  return <div className="mobile-session">
    <NoticeError error={error} />
    {session && <div className="mobile-activity">
      <span className="badge">{activityLabel(session)}</span>{session.activity?.unread ? <span className="muted small">有未查看运行动态</span> : null}
      {!session.live && session.can_resume && !session.archived_at && <button className="btn small primary" disabled={locked} onClick={() => intents.start(id, "resume")}>接续原会话</button>}
      {!session.live && !session.can_resume && session.resume_reason && <span className="muted small">{session.resume_reason}</span>}
      {session.activity?.state === "waiting" && <span className="muted small">请到电脑处理授权或确认。</span>}
      {tab === "mailbox" && !session.archived_at && <button className="btn small ghost mobile-mail-action"
        aria-label={writing ? "收起写信" : "写信"} aria-expanded={writing} disabled={!writing && locked}
        onClick={() => setWriting(value => !value)}><Icon name="chatPlus" />{writing ? "收起" : "写信"}</button>}
    </div>}
    {navigation}
    <History api={api} id={id} epoch={epoch} onError={onError} online={online} hidden={tab !== "history"} />
    {tab === "mailbox" && <Mailbox api={api} id={id} epoch={epoch} onError={onError} online={online} />}
    {session && !writingMail && (session.archived_at || !session.live) && <p className="mobile-composer-hint muted small">
      {session.archived_at ? "归档会话仅供查阅。" : session.can_resume ? "接续会话后即可发送消息。" : "终端未运行，可在信箱中写信。"}
    </p>}
    <Composer sent={memory.sent} drafts={memory.drafts} draftKey={"mail:" + id} mode="mail" hidden={!writingMail} completed={mailCompleted} disabled={locked}
      onSend={text => intents.start(id, "send", text)} />
    <Composer sent={memory.sent} drafts={memory.drafts} draftKey={"message:" + id} mode="message" hidden={writingMail || !!session?.archived_at}
      completed={intents.completed?.target === id && intents.completed.action === "message" ? intents.completed.request_id : undefined}
      disabled={locked || !session?.live || session.activity?.state === "waiting"} onSend={(text, delivery) => {
      const accepted = intents.start(id, "message", text, delivery);
      if (accepted) setTab("history");
      return accepted;
    }} />
  </div>;
}
function AgentDetail({ api, id, epoch, onError, open }: ViewProps & { id: string; open: (route: Route) => void }) {
  const { data, error } = useRead(async () => {
    const agent: Agent | undefined = (await api.agents()).find(a => a.id === id);
    if (!agent) throw new Error("智能体已不可用");
    const [sessions,tasks] = await Promise.all([agent.project_id ? api.sessions(agent.project_id) : [],
      agent.task_ids?.length ? api.tasks() : []]);
    return {agent,sessions,tasks:tasks.filter(t=>agent.task_ids?.includes(t.id))};
  }, epoch, onError);
  return <><Loading loaded={!!data} error={error} />
    {data && <>
      <h3>最近会话</h3>
      <SessionRows sessions={data.sessions} open={open} />
      {!data.sessions.length && <EmptyState title="暂无关联会话" />}
      {!!data.tasks.length && <><h3>负责的任务</h3>{data.tasks.map(t=><Row key={t.id} icon="tasks" title={t.title}
        subtitle={taskCaption(t)} onClick={()=>open({kind:"task",id:t.id,title:t.title})}/>)}</>}
      {data.agent.specialty && <details className="mobile-agent-specialty">
        <summary>职业专长</summary><p>{data.agent.specialty}</p>
      </details>}
    </>}
  </>;
}
function HomeScreenSteps() {
  return <ul className="mobile-install-steps">
    <li><strong>iPhone</strong> · Safari 的分享菜单 → 添加到主屏幕。如有“作为 Web App 打开”选项请开启。</li>
    <li><strong>Android</strong> · 浏览器菜单 → 安装应用、添加应用到主屏幕或创建快捷方式。</li>
    <li>打开前请保持 Tailscale 已连接。应用仅在前台更新。</li>
  </ul>;
}

export function AccessView({ api, status, reconnect, online, inline }: {
  inline?: boolean;
  api: MobileApi; status: Status; reconnect: () => void; online: boolean;
}) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const state = status.pairing_state;
  const pending = state === "pending";
  const canApply = state === "none" && !!status.device_name;
  const text = pending ? "请在目标电脑的「远程联机」中确认设备，获准后将自动进入。"
    : state === "disabled" ? "在目标电脑的「远程联机」中开启「允许同账号设备直连」，即可自动进入。"
    : state === "denied" ? "此设备已被阻止。可在目标电脑的「设备访问」中恢复。"
    : canApply ? "此设备使用其他 Tailscale 账号。申请后，请工作区所有者确认你的账号和设备。"
    : "目标工作区没有返回设备身份，请在目标电脑更新 NoEnding 后重试。";
  const controls = <>
    <p>{text}</p>
    <NoticeError error={error} />
    {canApply ? <button className="btn primary" disabled={!online || busy} onClick={async () => {
      setBusy(true); setError("");
      try { await api.requestAccess(); reconnect(); }
      catch (e) { setError(e instanceof Error ? e.message : "申请失败，请重试。"); }
      finally { setBusy(false); }
    }}>{busy ? "正在申请…" : "申请访问"}</button> :
      <button className="btn" disabled={!online} onClick={reconnect}>刷新状态</button>}
  </>;
  if (inline) return controls;
  return <main className="mobile-pair">
    <div className="mobile-pair-icon"><Icon name={pending ? "clock" : "shield"} /></div>
    <h1>{pending ? "等待确认" : state === "denied" ? "访问受限" : "连接工作区"}</h1>
    {controls}
  </main>;
}

function MobileDialog({ title, children, onClose }: { title: string; children: ReactNode; onClose: () => void }) {
  const ref = useRef<HTMLDialogElement>(null);
  useLayoutEffect(() => {
    const dialog = ref.current!;
    if (dialog.showModal) dialog.showModal();
    else dialog.open = true;
    return () => dialog.close?.();
  }, []);
  return <dialog className="modal" ref={ref} aria-label={title} aria-modal="true" onCancel={onClose}>
    <header className="modal-header">
      <h2>{title}</h2>
      <div className="modal-header-actions">
        <button className="btn ghost icon-button" aria-label="关闭弹窗" onClick={onClose}><Icon name="close" /></button>
      </div>
    </header>
    {children}
  </dialog>;
}

function Workspace({ api, epoch, onError, online, onRefresh, deviceName, memory, files, connectionSlot }: ViewProps & { connectionSlot?: HTMLElement | null; files?: boolean; memory: WorkspaceMemory; onRefresh: () => void; deviceName: string | null }) {
  // Only an opaque, per-authorization marker, an index and a dialog flag reach browser history.
  // Old entries cannot name a route after access changes or a full reload.
  const [navigationId] = useState(() => crypto.getRandomValues(new Uint32Array(4)).join("-"));
  const entries = useRef<Route[]>([memory.route ?? { kind: "session" }]);
  const position = useRef(0);
  const [current, setRoute] = useState<Route>(entries.current[0]);
  const route = current;
  const [query, setQuery] = useState({ session: "", agent: "" });
  const scroller = useRef<HTMLElement>(null);
  const scrollTops = useRef(memory.positions);
  useLayoutEffect(() => { memory.route = route; }, [route, memory]);
  const [dialog, setDialog] = useState<"connection" | "discard" | null>(null);
  const leavingOverlay = useRef(false);
  const routeKey = `${route.kind}:${route.id ?? ""}`;
  const intents = useIntent(api, epoch, online, onError, onRefresh);
  useEffect(() => {
    const done = intents.completed;
    if (!done || done.action === "resume") return;
    const key = (done.action === "send" ? "mail:" : "message:") + done.target;
    if (memory.drafts.get(key) === memory.sent.get(key)) memory.drafts.delete(key);
    memory.sent.delete(key);
  }, [intents.completed, memory]);
  function openDialog(next: "connection" | "discard") {
    // A system Back dismisses the overlay without navigating away from a draft.
    history.pushState({ mobileNavigation: navigationId, index: position.current, overlay: true }, "");
    setDialog(next);
  }
  const closeDialog = useCallback(() => {
    setDialog(null);
    // A quick status reply can re-enable the workspace before the asynchronous popstate.
    if (history.state?.mobileNavigation === navigationId && history.state.overlay && !leavingOverlay.current) {
      leavingOverlay.current = true;
      history.back();
    }
  }, [navigationId]);
  useEffect(() => {
    if (dialog === "discard" && !intents.record) closeDialog();
  }, [dialog, intents.record, closeDialog]);
  useLayoutEffect(() => {
    if (!online) {
      setDialog(null);
      return;
    }
    function restore() {
      const state = history.state;
      if (state?.mobileNavigation === navigationId && Number.isSafeInteger(state.index) && entries.current[state.index]) {
        position.current = state.index;
        // A stale forward entry must never reopen a confirmation.
        if (state.overlay) closeDialog();
      } else {
        position.current = 0;
        history.replaceState({ mobileNavigation: navigationId, index: 0 }, "");
      }
      if (!state?.overlay) leavingOverlay.current = false;
      setDialog(null);
      setRoute(entries.current[position.current]);
    }
    // Back/forward may have occurred while the workspace was hidden for verification.
    restore();
    window.addEventListener("popstate", restore);
    return () => window.removeEventListener("popstate", restore);
  }, [navigationId, online, closeDialog]);
  useLayoutEffect(() => {
    const element = scroller.current;
    const top = scrollTops.current.get(routeKey);
    if (!element || !top || !online) return;
    if (!element.querySelector("[data-mobile-loading]")) {
      element.scrollTop = top;
      return;
    }
    const observer = new MutationObserver(() => {
      if (element.querySelector("[data-mobile-loading]")) return;
      element.scrollTop = top;
      observer.disconnect();
    });
    observer.observe(element, { childList: true, subtree: true });
    return () => observer.disconnect();
  }, [routeKey, online]);
  function open(next: Route) {
    if (next.kind === route.kind && next.id === route.id) return;
    if (scroller.current) scrollTops.current.set(routeKey, scroller.current.scrollTop);
    const index = position.current + 1;
    history.pushState({ mobileNavigation: navigationId, index }, "");
    entries.current.splice(index, entries.current.length - index, next);
    position.current = index;
    setRoute(next);
  }
  function select(kind: ObjectKind) {
    if (scroller.current) scrollTops.current.set(routeKey, scroller.current.scrollTop);
    const next = { kind };
    position.current = 0;
    history.replaceState({ mobileNavigation: navigationId, index: 0 }, "");
    entries.current = [next];
    setRoute(next);
  }
  const props = { api, epoch, onError, online };
  const pageTitle = route.title ?? tabs.find(t => t.kind === route.kind)?.label;
  let content: ReactNode = null;
  if (route.id) {
    const detailProps = { ...props, id: route.id };
    content = route.kind === "session" ? <SessionDetail memory={memory} {...detailProps} intents={intents} /> :
      route.kind === "agent" ? <AgentDetail {...detailProps} open={open} /> :
      route.kind === "project" ? <ProjectDetail files={files} memory={memory} {...detailProps} open={open} /> : <TaskDetail key={detailProps.id} {...detailProps} />;
  }
  const listProps = { ...props, selected: route.id };
  const listing = route.kind === "session" ? <Sessions {...listProps} open={open} query={query.session} setQuery={session => setQuery(prev => ({ ...prev, session }))} />
      : route.kind === "agent" ? <Agents {...listProps} open={open} query={query.agent} setQuery={agent => setQuery(prev => ({ ...prev, agent }))} />
      : route.kind === "project" ? <Projects {...listProps} open={open} /> : <Tasks {...listProps} open={open} />;
  const connection = <button className="btn ghost mobile-connection-button" aria-label="设备与连接" title="设备与连接"
    onClick={() => openDialog("connection")}><span className="mobile-connection-dot" />已连接<Icon name="chevronDown" /></button>;
  return <div className="mobile-workspace" hidden={!online}>
    <div className="remote-reader">
    {online && connectionSlot && createPortal(connection, connectionSlot)}
    {route.id ? <header className="mobile-header">
      <button className="btn ghost mobile-icon-button" aria-label="返回" onClick={() => position.current ? history.back() : select(route.kind)}><Icon name="arrowLeft" /></button>
      <h1 className="mobile-header-title">{route.kind === "task" ? "任务详情" : pageTitle}</h1>
      <button className="btn ghost mobile-icon-button" aria-label="刷新" onClick={onRefresh}><Icon name="refresh" /></button>
    </header> : !connectionSlot && <header className="mobile-header"><BrandLockup cap={17} />{connection}</header>}
    {intents.notice && <div className="mobile-operation" role="status">
      <div className="mobile-operation-heading">
        <span>{intents.notice}</span>
        {!intents.record && <button className="btn ghost mobile-icon-button" aria-label="关闭操作提示" onClick={intents.dismissNotice}><Icon name="close" /></button>}
      </div>
      {intents.record && <div className="mobile-operation-actions">
        <button className="btn small" disabled={intents.phase === "sending" || intents.phase === "checking"} onClick={() => void intents.check()}>查询回执</button>
        {intents.phase === "missing" && intents.retryable && <button className="btn small" onClick={intents.retry}>重试原请求</button>}
        {(intents.phase === "missing" || intents.phase === "interrupted") && <button className="btn small" onClick={() => openDialog("discard")}>结束待确认</button>}
      </div>}
    </div>}
    <main ref={scroller} key={routeKey} className={`mobile-main ${route.id && route.kind === "session" ? "mobile-main-session" : ""}`}
      onScroll={event => { if (online) scrollTops.current.set(routeKey, event.currentTarget.scrollTop); }}>
      {!route.id && <h1 className="mobile-list-title">{pageTitle}</h1>}{route.id ? content : listing}
    </main>
    </div>
    {!route.id && <nav className="mobile-nav" aria-label="主导航">
      {tabs.map(tab => <button key={tab.kind} className="mobile-nav-button" aria-current={route.kind === tab.kind ? "page" : undefined}
        onClick={() => select(tab.kind)}><Icon name={tab.icon} />{tab.label}</button>)}
    </nav>}
    {dialog === "connection" && <MobileDialog title="设备与连接" onClose={closeDialog}>
      <p className="mobile-device-name"><span className="mobile-connection-dot" />{deviceName || "此设备已授权"}</p>
      <details className="mobile-install-guide"><summary>添加到主屏幕</summary><HomeScreenSteps /></details>
      <div className="mobile-dialog-actions">
        <button className="btn" onClick={() => { closeDialog(); onRefresh(); }}><Icon name="refresh" />重新检测</button>
      </div>
    </MobileDialog>}
    {dialog === "discard" && intents.record && <MobileDialog title="结束待确认操作？" onClose={closeDialog}>
      <p>请先在信箱或会话里核对结果。</p>
      <div className="mobile-dialog-actions">
        <button className="btn" onClick={closeDialog}>取消</button>
        <button className="btn primary" disabled={intents.phase !== "missing" && intents.phase !== "interrupted"}
          onClick={() => { closeDialog(); intents.discard(); }}>结束待确认</button>
      </div>
    </MobileDialog>}
  </div>;
}
export function useWorkspaceConnection(api: MobileApi, memory: WorkspaceMemory, onGrantChange?: (expectedGrant?: string) => void) {
  const [status, setStatus] = useState<Status | null>(null);
  const verified = useCallback((next: Status) => {
    if (onGrantChange && next.authorized && (!next.device_id || !api.forDevice)) {
      next = { ...next, authorized: false, pairing_state: "none", device_name: null };
    }
    const grant = next.device_id ?? next.device_name ?? "";
    if (memory.grant !== undefined && (!next.authorized || memory.grant !== grant)) onGrantChange?.(memory.grant);
    if (!next.authorized || (memory.grant !== undefined && memory.grant !== grant)) {
      resetMemory(memory, api.workspaceKey);
    }
    if (next.authorized) {
      memory.grant = grant;
      memory.intentKey = next.device_id ? api.forDevice?.(next.device_id).workspaceKey : api.workspaceKey;
    }
    setStatus(next);
  }, [api, memory, onGrantChange]);
  const { connection, error, epoch, reconnect } = useConnection(api, verified, onGrantChange ? memory : undefined);
  const onError = useCallback((e: unknown) => {
    if (!(e instanceof MobileError)) return;
    if (onGrantChange && (e.status === 401 || e.status === 403)) {
      // Never let a failed recheck turn an explicit revocation into offline access.
      const grant = status?.device_id;
      if (!grant || grant !== memory.grant) return;
      onGrantChange(grant);
      if (memory.grant === grant) resetMemory(memory, api.workspaceKey);
      setStatus(null);
    }
    if (e.status === 401 || e.status === 403 || e.status === 0) reconnect();
  }, [api, memory, onGrantChange, status?.device_id, reconnect]);
  const bound = useMemo(() => status?.device_id && api.forDevice ? api.forDevice(status.device_id) : api, [api, status?.device_id]);
  const online = connection === "online";
  return { status, bound, connection, online, onError, error, epoch, reconnect };
}
export default function MobileApp({ api = mobileApi, memory: saved, onState, connectionSlot }: {
  connectionSlot?: HTMLElement | null;
  api?: MobileApi; memory?: WorkspaceMemory; onState?: (state: Connection) => void;
}) {
  const [memory] = useState(() => saved ?? createMemory());
  const { status, bound, connection, online, onError, error, epoch, reconnect } = useWorkspaceConnection(api, memory);
  // Safari's virtual keyboard can shrink the visual viewport without
  // resizing the layout viewport. Adapt with the browser-reported height,
  // without moving the page or overriding user zoom.
  const root = useRef<HTMLDivElement>(null);
  useEffect(() => {
    const viewport = window.visualViewport;
    if (!viewport) return;
    const resize = () => {
      if (viewport.scale === 1) root.current?.style.setProperty("--mobile-viewport-height", `${viewport.height}px`);
      else root.current?.style.removeProperty("--mobile-viewport-height");
    };
    resize(); viewport.addEventListener("resize", resize);
    return () => viewport.removeEventListener("resize", resize);
  }, []);
  const state = online ? status?.authorized ? "online" : status?.pairing_state === "pending" ? "pending" : "unauthorized" : connection;
  useEffect(() => { onState?.(state); }, [onState, state]);
  return <div ref={root} className="mobile-shell">
    {status?.authorized && <Workspace connectionSlot={connectionSlot} memory={memory} files={status.allow_project_files} key={status.device_id ?? status.device_name} api={bound} epoch={epoch} onError={onError} online={online} onRefresh={reconnect}
      deviceName={status.device_name} />}
    {online && status && !status.authorized && <AccessView api={api} status={status} reconnect={reconnect} online={online} />}
    {!online && <main className="mobile-offline" aria-live="polite">
      <BrandLockup cap={19} /><h1>{connection === "checking" ? "正在核对连接…" : "暂时无法连接电脑"}</h1>
      {error && <Notice tone="warning">{error}</Notice>}
      <p className="muted">{connection === "checking" ? "正在确认工作区和设备授权，请稍候。" : "正在自动重连。如果长时间没有恢复，请检查两端的 Tailscale 和电脑上的 NoEnding 后台。"}</p>
      <button className="btn primary" onClick={reconnect}>重新连接</button>
    </main>}
  </div>;
}
