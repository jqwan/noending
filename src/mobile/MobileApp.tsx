import { useCallback, useEffect, useRef, useState, type ReactNode } from "react";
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
import "./mobile.css";

type Route = { kind: ObjectKind; id?: string; title?: string };
const tabs: { kind: ObjectKind; label: string; icon: IconName }[] = [
  { kind: "session", label: "会话", icon: "chat" }, { kind: "agent", label: "智能体", icon: "agent" },
  { kind: "project", label: "项目", icon: "project" }, { kind: "task", label: "任务", icon: "tasks" },
];
type ViewProps = { api: MobileApi; epoch: number; onError: (e: unknown) => void; online: boolean };
function activityLabel(session: Session) {
  if (session.archived_at) return "已归档";
  if (!session.live) return "未运行";
  const labels: Record<string, string> = { unknown: "状态未知", idle: "空闲", working: "工作中", waiting: "等待桌面确认", completed: "本轮结束", failed: "运行失败", interrupted: "已中断" };
  return labels[session.activity?.state ?? "unknown"] ?? "状态未知";
}
function sessionTitle(session: Session) { return session.title?.trim() || "未命名会话"; }
function NoticeError({ error }: { error: string }) { return error ? <Notice>{error}</Notice> : null; }
function Loading({ loaded, error, empty }: { loaded: boolean; error: string; empty?: boolean }) {
  return <><NoticeError error={error} />{!loaded && !error && <p className="muted mobile-placeholder">正在读取…</p>}
    {loaded && empty && <EmptyState title="暂无内容" />}</>;
}
function Row({ title, subtitle, badge, onClick }: { title: string; subtitle?: string; badge?: string; onClick: () => void }) {
  return <button className="mobile-row" onClick={onClick}>
    <span className="mobile-row-text"><strong>{title}</strong>{subtitle && <span className="muted">{subtitle}</span>}</span>
    {badge && <span className="badge">{badge}</span>}<Icon name="chevronRight" />
  </button>;
}
function SessionRows({ sessions, open }: { sessions: Session[]; open: (route: Route) => void }) {
  return <>{sessions.map(s => <Row key={s.id} title={sessionTitle(s)} subtitle={[s.agent, dateLabel(s.last_activity_at)].filter(Boolean).join(" · ")}
    badge={activityLabel(s)} onClick={() => open({ kind: "session", id: s.id, title: sessionTitle(s) })} />)}</>;
}
function Sessions({ api, epoch, onError, open }: ViewProps & { open: (route: Route) => void }) {
  const { data, error } = useRead(() => api.sessions(), epoch, onError);
  return <><Loading loaded={!!data} error={error} empty={!data?.length} />{data && data.length >= 100 && <p className="muted small">显示最近 100 个会话。更早的会话可从相关项目查找。</p>}<SessionRows sessions={data ?? []} open={open} /></>;
}
function Agents({ api, epoch, onError, open }: ViewProps & { open: (route: Route) => void }) {
  const { data, error } = useRead(api.agents, epoch, onError);
  return <><Loading loaded={!!data} error={error} empty={!data?.length} />
    {data?.map(a => <Row key={a.id} title={a.name} subtitle={a.intro ?? undefined} onClick={() => open({ kind: "agent", id: a.id, title: a.name })} />)}</>;
}
function Projects({ api, epoch, onError, open }: ViewProps & { open: (route: Route) => void }) {
  const { data, error } = useRead(api.projects, epoch, onError);
  return <><Loading loaded={!!data} error={error} empty={!data?.length} />
    {data?.map(p => <Row key={p.id} title={p.name} onClick={() => open({ kind: "project", id: p.id, title: p.name })} />)}</>;
}
function Tasks({ api, epoch, onError, open }: ViewProps & { open: (route: Route) => void }) {
  const { data, error } = useRead(() => api.tasks(), epoch, onError);
  return <><Loading loaded={!!data} error={error} empty={!data?.length} />
    {data?.map(t => <Row key={t.id} title={t.title} subtitle={t.description} onClick={() => open({ kind: "task", id: t.id, title: t.title })} />)}</>;
}
function ProjectDetail({ api, id, epoch, onError, open }: ViewProps & { id: string; open: (route: Route) => void }) {
  const { data, error } = useRead(async () => {
    const [project, sessions, tasks] = await Promise.all([api.project(id), api.sessions(id), api.tasks(id)]);
    return { project, sessions, tasks };
  }, epoch, onError);
  return <><Loading loaded={!!data} error={error} />
    {data && <><h2 className="mobile-detail-heading">{data.project.name}</h2><h3>项目会话</h3>
      <SessionRows sessions={data.sessions} open={open} />
      {!data.sessions.length && <EmptyState title="暂无关联会话" />}
      <h3>项目任务</h3>
      {data.tasks.map(t => <Row key={t.id} title={t.title} subtitle={t.description} onClick={() => open({ kind: "task", id: t.id, title: t.title })} />)}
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
  return <div className="mobile-mailbox">
    <p className="muted small">信箱保存与智能体查阅不同；手机浏览不会标记智能体已读。</p>
    <Loading loaded={!!data} error={error} empty={!letters.length} />
    {data && <p className="muted small">{data.unread} 封未查阅</p>}
    {letters.map(letter => <article className="mobile-document" key={letter.id}>
      <div className="mobile-message-meta"><strong>{remoteOrigin(letter) ?? (letter.sender_session_id ? "会话" : "用户")}来信</strong>
        <span>{letter.read_at ? "已查阅" : "未查阅"}</span></div>
      <p className="mobile-message-content">{letter.body}</p><div className="small muted">{dateLabel(letter.created_at)}</div>
    </article>)}
    {next != null && <button className="btn mobile-older" disabled={!online || loading} onClick={() => setDepth(n => n + 1)}>{loading ? "读取中…" : "更早的来信"}</button>}
  </div>;
}
function Composer({ disabled, onSend, completed, mode }: { disabled: boolean; onSend: (text: string, delivery: TerminalMessageDelivery) => boolean; completed?: string; mode: "mail" | "message" }) {
  const [text, setText] = useState("");
  const [delivery, setDelivery] = useState<TerminalMessageDelivery>("queue");
  const sent = useRef("");
  const priorCompletion = useRef(completed);
  useEffect(() => {
    if (completed && completed !== priorCompletion.current && text === sent.current) setText("");
    priorCompletion.current = completed;
  }, [completed, text]);
  const oversize = new TextEncoder().encode(text).length > 16384;
  const mail = mode === "mail";
  return <form className={mail ? "mobile-composer" : "terminal-message-composer"} onSubmit={e => {
    e.preventDefault();
    if (text.trim() && !disabled && !oversize && onSend(text, delivery)) sent.current = text;
  }}>
    <label className="mobile-sr-only" htmlFor={`mobile-composer-${mode}`}>{mail ? "信件正文" : "消息内容"}</label>
    <textarea id={`mobile-composer-${mode}`} rows={2} placeholder={mail ? "给当前会话写信…" : "给终端发消息…"} value={text} onChange={e => setText(e.target.value)} />
    {mail ? <button className="btn accent" type="submit" disabled={disabled || oversize || !text.trim()}><Icon name="send" />发信</button> :
      <TerminalMessageActions delivery={delivery} onDeliveryChange={setDelivery}
        disableMode={disabled} disableSend={disabled || oversize || !text.trim()} manualInput />}
    {oversize && <p className="danger small" role="alert">{mail ? "来信" : "消息"}不得超过 16 KiB，请缩短正文。</p>}
  </form>;
}
type Intents = ReturnType<typeof useIntent>;
function SessionDetail({ api, id, epoch, onError, online, intents }: ViewProps & { id: string; intents: Intents }) {
  const { data: session, error } = useRead(() => api.session(id), epoch, onError);
  const [tab, setTab] = useState<"history" | "mailbox">("history");
  const [writing, setWriting] = useState(false);
  const mailCompleted = intents.completed?.target === id && intents.completed.action === "send" ? intents.completed.request_id : undefined;
  const priorMail = useRef(mailCompleted);
  useEffect(() => { if (mailCompleted && mailCompleted !== priorMail.current) setWriting(false); priorMail.current = mailCompleted; }, [mailCompleted]);
  const locked = !online || !session || !!session.archived_at || !!intents.record;
  return <div className="mobile-session">
    <NoticeError error={error} />
    {session && <div className="mobile-activity">
      <span className="badge">{activityLabel(session)}</span>{session.activity?.unread ? <span className="muted small">有未查看运行动态</span> : null}
      {!session.live && session.can_resume && <button className="btn small" disabled={!online || !!intents.record} onClick={() => intents.start(id, "resume")}>接续原会话</button>}
      {!session.live && !session.can_resume && session.resume_reason && <span className="muted small">{session.resume_reason}</span>}
      {session.activity?.state === "waiting" && <span className="muted small">请到电脑处理授权或确认。</span>}
    </div>}
    <div className="mobile-segment" role="group" aria-label="会话内容">
      <button className="btn" aria-pressed={tab === "history"} onClick={() => setTab("history")}>历史消息</button>
      <button className="btn" aria-pressed={tab === "mailbox"} onClick={() => setTab("mailbox")}>信箱</button>
    </div>
    {tab === "mailbox" && <div className="mobile-mailbox-toolbar">
      <span className="muted small">信箱</span>
      <button className="btn small ghost" aria-label={writing ? "收起写信" : "写信"} aria-expanded={writing} disabled={!writing && locked} onClick={() => setWriting(value => !value)}><Icon name="chatPlus" />{writing ? "收起" : "写信"}</button>
    </div>}
    <div className="mobile-mail-composer" hidden={!writing || tab !== "mailbox"}>
      <Composer mode="mail" completed={mailCompleted} disabled={locked} onSend={text => intents.start(id, "send", text)} />
    </div>
    {tab === "history" ? <History api={api} id={id} epoch={epoch} onError={onError} online={online} />
      : <Mailbox api={api} id={id} epoch={epoch} onError={onError} online={online} />}
    {session && (session.archived_at || !session.live) && <p className="mobile-composer-hint muted small">
      {session.archived_at ? "归档会话仅供查阅。" : session.can_resume ? "接续会话后即可发送消息。" : "终端未运行，可在信箱中写信。"}
    </p>}
    <Composer mode="message" completed={intents.completed?.target === id && intents.completed.action === "message" ? intents.completed.request_id : undefined} disabled={locked || !session?.live || session.activity?.state === "waiting"} onSend={(text, delivery) => {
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
    {data && <><h2 className="mobile-detail-heading">{data.agent.name}</h2>
      {data.agent.intro && <p className="muted mobile-agent-intro">{data.agent.intro}</p>}
      <h3>最近会话</h3>
      <SessionRows sessions={data.sessions} open={open} />
      {!data.sessions.length && <EmptyState title="暂无关联会话" />}
    </>}
  </>;
}
function HomeScreenSteps() {
  return <>
    <p className="muted small">iPhone 在 Safari 分享菜单选择“添加到主屏幕”，如有“作为 Web App 打开”选项请开启。</p>
    <p className="muted small">Android 在 Chrome 的“更多”菜单中安装网页应用或创建主屏幕快捷方式。</p>
    <p className="muted small">主屏幕首次打开若需授权，请重新配对。应用仅在前台更新。</p>
  </>;
}

function PairView({ api, status, reconnect, online }: { api: MobileApi; status: Status; reconnect: () => void; online: boolean }) {
  const [code, setCode] = useState(""); const [name, setName] = useState("");
  const [error, setError] = useState(""); const [busy, setBusy] = useState(false);
  const submitting = useRef(false);
  const [submitted, setSubmitted] = useState(false);
  const pending = status.pairing_state === "pending" || submitted && status.pairing_state === "none";
  useEffect(() => { if (status.pairing_state === "denied" || status.pairing_state === "expired") setSubmitted(false); }, [status.pairing_state]);
  return <main className="mobile-pair">
    <div className="mobile-pair-icon"><Icon name="lock" /></div>
    <h1>{pending ? "等待电脑确认" : "授权此设备"}</h1>
    <p className="muted">{pending ? "请在电脑设置 → 远程联机确认此设备。确认后会自动进入。" : "在电脑打开设置 → 远程联机，生成一次性配对码。手机必须已接入获准的 Tailscale 私网。"}</p>
    {status.pairing_state === "denied" && <Notice tone="warning">电脑拒绝了本次配对，请重新生成配对码。</Notice>}
    {status.pairing_state === "expired" && <Notice tone="warning">配对已过期，请重新生成配对码。</Notice>}
    <NoticeError error={error} />
    {!pending && <form className="mobile-pair-form" onSubmit={async e => {
      e.preventDefault(); if (submitting.current || !online || !code.trim() || !name.trim()) return;
      submitting.current = true; setBusy(true); setError("");
      try { await api.pair(code.trim(), name.trim()); setCode(""); setSubmitted(true); reconnect(); }
      catch (e) { setError(e instanceof Error ? e.message : "配对失败"); reconnect(); }
      finally { setBusy(false); submitting.current = false; }
    }}>
      <label>设备名称<input type="text" value={name} placeholder="例如我的手机" autoComplete="off" onChange={e => setName(e.target.value)} maxLength={80} /></label>
      <label>配对码<input type="text" value={code} placeholder="电脑显示的配对码" autoComplete="off" autoCapitalize="off" autoCorrect="off" spellCheck={false} onChange={e => setCode(e.target.value)} maxLength={80} /></label>
      <button className="btn primary" type="submit" disabled={busy || !online || !name.trim() || !code.trim()}>{busy ? "正在请求…" : "请求配对"}</button>
    </form>}
    {pending && <><button className="btn" onClick={reconnect}>查看确认状态</button>{status.pairing_state === "none" && <button className="btn" onClick={() => setSubmitted(false)}>重新配对</button>}</>}
    <details className="mobile-install-guide"><summary>添加到主屏幕</summary><HomeScreenSteps /></details>
  </main>;
}

function Workspace({ api, epoch, onError, online, onRefresh, onLogout, deviceName }: ViewProps & { onRefresh: () => void; onLogout: () => void; deviceName: string | null }) {
  const [route, setRoute] = useState<Route>({ kind: "session" });
  const [stack, setStack] = useState<Route[]>([]);
  const intents = useIntent(api, epoch, online, onError, onRefresh);
  function open(next: Route) { setStack(s => [...s, route]); setRoute(next); }
  function back() { if (stack.length) { setRoute(stack[stack.length - 1]); setStack(s => s.slice(0, -1)); } else setRoute({ kind: route.kind }); }
  const props = { api, epoch, onError, online };
  let content: ReactNode;
  if (route.id) {
    const detailProps = { ...props, id: route.id };
    content = route.kind === "session" ? <SessionDetail {...detailProps} intents={intents} /> :
      route.kind === "agent" ? <AgentDetail {...detailProps} open={open} /> :
      route.kind === "project" ? <ProjectDetail {...detailProps} open={open} /> : <TaskDetail {...detailProps} />;
  } else {
    content = route.kind === "session" ? <Sessions {...props} open={open} /> : route.kind === "agent" ? <Agents {...props} open={open} />
      : route.kind === "project" ? <Projects {...props} open={open} /> : <Tasks {...props} open={open} />;
  }
  return <div className="mobile-workspace" hidden={!online}>
    <header className="mobile-header">
      {route.id ? <button className="btn ghost mobile-icon-button" aria-label="返回" onClick={back}><Icon name="arrowLeft" /></button> : <BrandLockup cap={16} />}
      <div className="mobile-header-title">{route.id ? route.title : tabs.find(t => t.kind === route.kind)?.label}</div>
      <button className="btn ghost mobile-icon-button" aria-label="刷新" onClick={onRefresh}><Icon name="refresh" /></button>
    </header>
    {intents.notice && <div className="mobile-operation" role="status">
      <span>{intents.notice}</span>
      {intents.record && <div className="mobile-operation-actions">
        <button className="btn small" disabled={intents.phase === "sending" || intents.phase === "checking"} onClick={() => void intents.check()}>查询回执</button>
        {intents.phase === "missing" && intents.retryable && <button className="btn small" onClick={intents.retry}>重试原请求</button>}
        {(intents.phase === "missing" || intents.phase === "interrupted") && <button className="btn small" onClick={() => {
          if (window.confirm("已核对信箱和会话状态，结束本次待确认操作？")) intents.discard();
        }}>结束待确认</button>}
      </div>}
    </div>}
    <main key={route.kind + ":" + (route.id ?? "")} className={`mobile-main ${route.id && route.kind === "session" ? "mobile-main-session" : ""}`}>{content}</main>
    {!route.id && <details className="mobile-device-menu"><summary>{deviceName ? `已连接 · 设备：${deviceName}` : "已连接 · 设备已授权"}</summary>
      <HomeScreenSteps />
      <button className="btn" onClick={() => { if (window.confirm("退出此设备的远程联机授权？")) onLogout(); }}>退出授权</button></details>}
    <nav className="mobile-nav" aria-label="主导航">
      {tabs.map(tab => <button key={tab.kind} className="mobile-nav-button" aria-current={route.kind === tab.kind ? "page" : undefined}
        onClick={() => { setStack([]); setRoute({ kind: tab.kind }); }}><Icon name={tab.icon} />{tab.label}</button>)}
    </nav>
  </div>;
}
export default function MobileApp({ api = mobileApi }: { api?: MobileApi }) {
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
            if (!next.authorized) clearIntent();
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
  }, [api]);
  useEffect(() => {
    active.current = true; reconnect();
    const visibility = () => { if (document.visibilityState !== "hidden") reconnect(true); else { version.current++; setConnection("checking"); } };
    const online = () => reconnect(true);
    const offline = () => { version.current++; setConnection("offline"); setError("网络已断开。"); };
    const timer = window.setInterval(() => { if (document.visibilityState !== "hidden") reconnect(); }, 3000);
    document.addEventListener("visibilitychange", visibility); window.addEventListener("pageshow", online);
    window.addEventListener("online", online); window.addEventListener("offline", offline);
    return () => {
      active.current = false; version.current++; dirty.current = false; window.clearInterval(timer);
      document.removeEventListener("visibilitychange", visibility); window.removeEventListener("pageshow", online);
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
  const online = connection === "online";
  return <div ref={root} className="mobile-shell">
    {status?.authorized && <Workspace api={api} epoch={epoch} onError={onError} online={online} onRefresh={() => reconnect(true)}
      deviceName={status.device_name} onLogout={async () => {
        loggingOut.current = true; version.current++; setConnection("checking");
        try { await api.logout(); clearIntent(); setStatus(null); } catch (e) { setError(e instanceof Error ? e.message : "退出失败"); }
        finally { loggingOut.current = false; reconnect(true); }
      }} />}
    {online && status && !status.authorized && <><header className="mobile-header"><BrandLockup cap={19} /><span className="badge">远程联机</span></header>
      <PairView api={api} status={status} reconnect={() => reconnect()} online={online} /></>}
    {!online && <main className="mobile-offline" aria-live="polite">
      <BrandLockup cap={19} /><h1>{connection === "checking" ? "正在核对连接…" : "暂时无法连接电脑"}</h1>
      {error && <Notice tone="warning">{error}</Notice>}
      <p className="muted">请检查手机 Tailscale VPN、私网权限、电脑是否在线以及 NoEnding 远程联机服务。恢复连接后会重新核对设备授权。</p>
      <button className="btn primary" onClick={() => reconnect(true)}>重新连接</button>
    </main>}
  </div>;
}
