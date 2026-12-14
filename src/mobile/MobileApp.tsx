import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, type ReactNode } from "react";
import BrandLockup from "../components/BrandLockup";
import Icon, { type IconName } from "../components/Icon";
import Notice from "../components/Notice";
import EmptyState from "../components/EmptyState";
import TerminalMessageActions from "../components/TerminalMessageActions";
import type { TerminalMessageDelivery } from "../types";
import { remoteOrigin } from "../features/sessions/mailboxOrigin";
import { mobileApi } from "./api";
import { MobileError, type Agent, type Letter, type MobileApi, type ObjectKind, type Session, type Status } from "./contracts";
import History, { dateLabel } from "./History";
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
  browsing: Map<string, import("./contracts").FileRequest>;
}
export const createMemory = (): WorkspaceMemory => ({ sent: new Map(), drafts: new Map(), positions: new Map(), browsing: new Map() });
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
  return <>{sessions.map(s => <Row key={s.id} current={selected === s.id} icon="chat" title={sessionTitle(s)} subtitle={[s.agent, dateLabel(s.last_activity_at)].filter(Boolean).join(" · ")}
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
    {agents.map(a => <Row key={a.id} current={selected === a.id} icon="agent" title={a.name} subtitle={a.intro ?? undefined} onClick={() => open({ kind: "agent", id: a.id, title: a.name })} />)}
  </>;
}
function Projects({ selected, api, epoch, onError, open }: ViewProps & { open: (route: Route) => void }) {
  const { data, error } = useRead(api.projects, epoch, onError);
  return <><Loading loaded={!!data} error={error} empty={!data?.length} />
    {data?.map(p => <Row key={p.id} current={selected === p.id} icon="project" title={p.name} onClick={() => open({ kind: "project", id: p.id, title: p.name })} />)}</>;
}
function Tasks({ selected, api, epoch, onError, open }: ViewProps & { open: (route: Route) => void }) {
  const { data, error } = useRead(() => api.tasks(), epoch, onError);
  return <><Loading loaded={!!data} error={error} empty={!data?.length} />
    {data?.map(t => <Row key={t.id} current={selected === t.id} icon="tasks" title={t.title} subtitle={t.description} onClick={() => open({ kind: "task", id: t.id, title: t.title })} />)}</>;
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
      {data.tasks.map(t => <Row key={t.id} icon="tasks" title={t.title} subtitle={t.description} onClick={() => open({ kind: "task", id: t.id, title: t.title })} />)}
      {!data.tasks.length && <EmptyState title="暂无关联任务" />}
    </>}
  </>;
}
function TaskDetail({ api, id, epoch, onError }: ViewProps & { id: string }) {
  const { data, error } = useRead(() => api.task(id), epoch, onError);
  return <><Loading loaded={!!data} error={error} />{data && <><h2 className="mobile-detail-heading">{data.title}</h2>
    <article className="mobile-document">{data.description || "暂无说明"}</article>
    <h3>任务事项 · {data.items.length}</h3>
    {data.items.map(item => <article className="mobile-document" key={item.id}><strong>{item.title}</strong><p>{item.description}</p>
      {!!item.details.length && <ul>{item.details.map((detail, i) => <li key={i}>{detail}</li>)}</ul>}</article>)}
  </>}</>;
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
    <p className="mobile-list-caption">手机浏览不会标记为智能体已查阅。</p>
    <Loading loaded={!!data} error={error} />
    {data && !letters.length && <EmptyState title="暂无来信" />}
    {!!data?.unread && <p className="mobile-list-caption">{data.unread} 封尚未被智能体查阅</p>}
    {letters.map(letter => <article className="mobile-document" key={letter.id}>
      <div className="mobile-message-meta"><strong>{remoteOrigin(letter) ?? (letter.sender_session_id ? "会话" : "用户")}来信</strong>
        <span>{letter.read_at ? "已查阅" : "未查阅"}</span></div>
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
    <div className="mobile-segment" role="group" aria-label="会话内容">
      <button className="btn ghost" aria-pressed={tab === "history"} onClick={() => setTab("history")}><Icon name="chatLines" />历史消息</button>
      <button className="btn ghost" aria-pressed={tab === "mailbox"} onClick={() => setTab("mailbox")}><Icon name="inbox" />信箱</button>
    </div>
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
    return { agent, sessions: agent.project_id ? await api.sessions(agent.project_id) : [] };
  }, epoch, onError);
  return <><Loading loaded={!!data} error={error} />
    {data && <>
      <h3>最近会话</h3>
      <SessionRows sessions={data.sessions} open={open} />
      {!data.sessions.length && <EmptyState title="暂无关联会话" />}
      {data.agent.intro && <details className="mobile-agent-intro">
        <summary>简介</summary><p>{data.agent.intro}</p>
      </details>}
    </>}
  </>;
}
function HomeScreenSteps() {
  return <ul className="mobile-install-steps">
    <li><strong>iPhone</strong> · Safari 的分享菜单 → 添加到主屏幕。如有“作为 Web App 打开”选项请开启。</li>
    <li><strong>Android</strong> · 浏览器菜单 → 安装应用、添加应用到主屏幕或创建快捷方式。</li>
    <li>主屏幕首次打开若需授权，请重新配对。应用仅在前台更新。</li>
  </ul>;
}

function PairView({ api, status, reconnect, online, desktop, initialCode }: { initialCode?: string; desktop?: boolean; api: MobileApi; status: Status; reconnect: () => void; online: boolean }) {
  const [code, setCode] = useState(initialCode ?? ""); const [name, setName] = useState("");
  const [error, setError] = useState(""); const [busy, setBusy] = useState(false);
  const submitting = useRef(false);
  const [submitted, setSubmitted] = useState(false);
  const pending = status.pairing_state === "pending" || submitted && status.pairing_state === "none";
  const deviceName = name.trim();
  const nameTooLong = Array.from(deviceName).length > 64;
  const validCode = /^[0-9A-F]{8}$/.test(code);
  const canPair = validCode && !!deviceName && !nameTooLong;
  useEffect(() => { if (status.pairing_state === "denied" || status.pairing_state === "expired") setSubmitted(false); }, [status.pairing_state]);
  return <main className="mobile-pair">
    <div className="mobile-pair-icon"><Icon name={pending ? "clock" : "lock"} /></div>
    <h1>{pending ? "等待电脑确认" : "授权此设备"}</h1>
    <p className="muted">{pending ? "请在电脑上确认设备，手机会自动进入。" : "手机接入同一 Tailscale 私网后，在电脑「设置 → 远程联机 → 添加设备」生成配对码。"}</p>
    {status.pairing_state === "denied" && <Notice tone="warning">电脑拒绝了本次配对，请重新生成配对码。</Notice>}
    {status.pairing_state === "expired" && <Notice tone="warning">配对已过期，请重新生成配对码。</Notice>}
    <NoticeError error={error} />
    {!pending && <form className="mobile-pair-form" onSubmit={async e => {
      e.preventDefault(); if (submitting.current || !online || !canPair) return;
      submitting.current = true; setBusy(true); setError("");
      try { await api.pair(code, deviceName); setCode(""); setSubmitted(true); reconnect(); }
      catch (e) { setError(e instanceof Error ? e.message : "配对失败"); reconnect(); }
      finally { setBusy(false); submitting.current = false; }
    }}>
      <label>设备名称<input type="text" value={name} placeholder="例如我的手机" autoComplete="off" onChange={e => setName(e.target.value)} maxLength={128} aria-invalid={nameTooLong} /></label>
      {nameTooLong && <p className="danger small">设备名称最多 64 个字符。</p>}
      <label>配对码<input className="mobile-pair-code" type="text" value={code} placeholder="8 位配对码" maxLength={32} aria-invalid={!!code && !validCode} autoComplete="off" autoCapitalize="characters" autoCorrect="off" spellCheck={false}
        onChange={e => setCode(e.target.value.replace(/\s+/g, "").toUpperCase())} /></label>
      {code && !validCode && <span className="muted small">请输入 8 位数字或字母 A–F。</span>}
      <button className="btn primary" type="submit" disabled={busy || !online || !canPair}>{busy ? "正在请求…" : "请求配对"}</button>
    </form>}
    {pending && <><button className="btn" onClick={reconnect}>查看确认状态</button>{status.pairing_state === "none" && <button className="btn" onClick={() => setSubmitted(false)}>重新配对</button>}</>}
    {!desktop && <details className="mobile-install-guide"><summary>添加到主屏幕</summary><HomeScreenSteps /></details>}
  </main>;
}

// The desktop dialog module also imports the Tauri client. Keep this build browser-only.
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

function Workspace({ api, epoch, onError, online, onRefresh, onLogout, deviceName, memory, files, desktop }: ViewProps & { desktop?: boolean; files?: boolean; memory: WorkspaceMemory; onRefresh: () => void; onLogout: () => void; deviceName: string | null }) {
  // Only an opaque, per-authorization marker, an index and a dialog flag reach browser history.
  // Old entries cannot name a route after logout, re-pairing or a full reload.
  const [navigationId] = useState(() => crypto.getRandomValues(new Uint32Array(4)).join("-"));
  const entries = useRef<Route[]>([memory.route ?? { kind: "session" }]);
  const position = useRef(0);
  const [route, setRoute] = useState<Route>(entries.current[0]);
  const [query, setQuery] = useState({ session: "", agent: "" });
  const scroller = useRef<HTMLElement>(null);
  const scrollTops = useRef(memory.positions);
  useLayoutEffect(() => { memory.route = route; }, [route, memory]);
  const [dialog, setDialog] = useState<"connection" | "logout" | "discard" | null>(null);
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
      route.kind === "project" ? <ProjectDetail files={files} memory={memory} {...detailProps} open={open} /> : <TaskDetail {...detailProps} />;
  }
  const listProps = { ...props, selected: route.id };
  const listing = route.kind === "session" ? <Sessions {...listProps} open={open} query={query.session} setQuery={session => setQuery(prev => ({ ...prev, session }))} />
      : route.kind === "agent" ? <Agents {...listProps} open={open} query={query.agent} setQuery={agent => setQuery(prev => ({ ...prev, agent }))} />
      : route.kind === "project" ? <Projects {...listProps} open={open} /> : <Tasks {...listProps} open={open} />;
  return <div className="mobile-workspace" hidden={!online}>
    {desktop && route.id && <aside className="remote-list-pane" aria-label="工作区列表">
      <h2>{tabs.find(t => t.kind === route.kind)?.label}</h2>{listing}
    </aside>}
    <div className="remote-reader">
    <header className="mobile-header">
      {route.id ? <>
        <button className="btn ghost mobile-icon-button" aria-label="返回" onClick={() => position.current ? history.back() : select(route.kind)}><Icon name="arrowLeft" /></button>
        <h1 className="mobile-header-title">{pageTitle}</h1>
        <button className="btn ghost mobile-icon-button" aria-label="刷新" onClick={onRefresh}><Icon name="refresh" /></button>
      </> : <>
        <BrandLockup cap={17} />
        <button className="btn ghost mobile-connection-button" aria-label="设备与连接" onClick={() => openDialog("connection")}><span className="mobile-connection-dot" />已连接<Icon name="chevronDown" /></button>
      </>}
    </header>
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
    {(desktop || !route.id) && <nav className="mobile-nav" aria-label="主导航">
      {tabs.map(tab => <button key={tab.kind} className="mobile-nav-button" aria-current={route.kind === tab.kind ? "page" : undefined}
        onClick={() => select(tab.kind)}><Icon name={tab.icon} />{tab.label}</button>)}
      {desktop && route.id && <button className="mobile-nav-button" aria-label="设备与连接" onClick={() => openDialog("connection")}>
        <Icon name="desktop" />连接
      </button>}
    </nav>}
    {dialog === "connection" && <MobileDialog title="设备与连接" onClose={closeDialog}>
      <p className="mobile-device-name"><span className="mobile-connection-dot" />{deviceName || "此设备已授权"}</p>
      {!desktop && <details className="mobile-install-guide"><summary>添加到主屏幕</summary><HomeScreenSteps /></details>}
      <div className="mobile-dialog-actions">
        <button className="btn" onClick={() => { closeDialog(); onRefresh(); }}><Icon name="refresh" />重新检测</button>
        <button className="btn ghost danger" onClick={() => setDialog("logout")}>退出授权</button>
      </div>
    </MobileDialog>}
    {dialog === "logout" && <MobileDialog title="退出此设备的授权？" onClose={closeDialog}>
      <p>此设备下次访问时需要重新配对。</p>
      <div className="mobile-dialog-actions">
        <button className="btn" onClick={closeDialog}>取消</button>
        <button className="btn danger" onClick={() => { closeDialog(); onLogout(); }}>退出授权</button>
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
export default function MobileApp({ api = mobileApi, memory: saved, onState, desktop, initialCode }: {
  initialCode?: string;
  api?: MobileApi; memory?: WorkspaceMemory; desktop?: boolean; onState?: (state: Connection) => void;
}) {
  const [memory] = useState(() => saved ?? createMemory());
  const reset = useCallback(() => resetMemory(memory, api.workspaceKey), [api, memory]);
  const [status, setStatus] = useState<Status | null>(null);
  const [connection, setConnection] = useState<"checking" | "online" | "offline">("checking");
  const [epoch, setEpoch] = useState(0);
  const [error, setError] = useState("");
  const loggingOut = useRef(false);

  const active = useRef(false); const inFlight = useRef(false); const dirty = useRef(false); const version = useRef(0);
  const reconnect = useCallback((verify = false) => {
    if (loggingOut.current) return;
    if (verify) { version.current++; setConnection("checking"); }
    dirty.current = true;
    if (inFlight.current) return;
    inFlight.current = true;
    void (async () => {
      while (active.current && dirty.current) {
        dirty.current = false; const currentVersion = version.current;
        try {
          const next = await api.status();
          if (active.current && currentVersion === version.current) {
            // A second tab can replace the authorized device while this page is asleep.
            const grant = next.device_id ?? next.device_name ?? "";
            if (!next.authorized || (memory.grant !== undefined && memory.grant !== grant)) reset();
            if (next.authorized) {
              memory.grant = grant;
              memory.intentKey = next.device_id ? api.forDevice?.(next.device_id).workspaceKey : api.workspaceKey;
            }
            setStatus(next); setConnection("online"); setError(""); setEpoch(n => n + 1);
          }
        } catch (e) {
          if (active.current && currentVersion === version.current) {
            setConnection("offline"); setError(e instanceof Error ? e.message : "无法连接电脑");
          }
        }
      }
      inFlight.current = false;
    })();
  }, [api, memory, reset]);
  useEffect(() => {
    active.current = true; reconnect();
    const suspend = () => { version.current++; dirty.current = false; setConnection("checking"); };
    const online = () => { if (!document.hidden) reconnect(true); };
    const visibility = () => { if (document.hidden) suspend(); else online(); };
    const offline = () => { version.current++; setConnection("offline"); setError("网络已断开。"); };
    const timer = window.setInterval(() => { if (document.visibilityState !== "hidden") reconnect(); }, 3000);
    document.addEventListener("visibilitychange", visibility); window.addEventListener("pageshow", online);
    window.addEventListener("pagehide", suspend);
    window.addEventListener("online", online); window.addEventListener("offline", offline);
    return () => {
      active.current = false; version.current++; dirty.current = false; window.clearInterval(timer);
      document.removeEventListener("visibilitychange", visibility); window.removeEventListener("pageshow", online);
      window.removeEventListener("pagehide", suspend);
      window.removeEventListener("online", online); window.removeEventListener("offline", offline);
    };
  }, [reconnect]);
  const onError = useCallback((e: unknown) => {
    if (e instanceof MobileError && (e.status === 401 || e.status === 403 || e.status === 0)) reconnect(true);
  }, [reconnect]);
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
  const bound = useMemo(() => status?.device_id && api.forDevice ? api.forDevice(status.device_id) : api, [api, status?.device_id]);
  const online = connection === "online";
  const state = online ? status?.authorized ? "online" : status?.pairing_state === "pending" ? "pending" : "unauthorized" : connection;
  useEffect(() => { onState?.(state); }, [onState, state]);
  return <div ref={root} className="mobile-shell">
    {status?.authorized && <Workspace memory={memory} files={status.allow_project_files} desktop={desktop} key={status.device_id ?? status.device_name} api={bound} epoch={epoch} onError={onError} online={online} onRefresh={() => reconnect(true)}
      deviceName={status.device_name} onLogout={async () => {
        loggingOut.current = true; version.current++; setConnection("checking");
        try { await bound.logout(); reset(); setStatus(null); } catch (e) { setError(e instanceof Error ? e.message : "退出失败"); }
        finally { loggingOut.current = false; reconnect(true); }
      }} />}
    {online && status && !status.authorized && <><header className="mobile-header"><BrandLockup cap={19} /><span className="badge">远程联机</span></header>
      <PairView initialCode={initialCode} desktop={desktop} api={api} status={status} reconnect={() => reconnect()} online={online} /></>}
    {!online && <main className="mobile-offline" aria-live="polite">
      <BrandLockup cap={19} /><h1>{connection === "checking" ? "正在核对连接…" : "暂时无法连接电脑"}</h1>
      {error && <Notice tone="warning">{error}</Notice>}
      <p className="muted">请检查 Tailscale 和目标电脑的远程联机服务。恢复连接后会重新核对设备授权。</p>
      <button className="btn primary" onClick={() => reconnect(true)}>重新连接</button>
    </main>}
  </div>;
}
