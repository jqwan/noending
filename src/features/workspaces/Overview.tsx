import { useEffect, useState } from "react";
import Icon, { type IconName } from "../../components/Icon";
import { MobileError, type ObjectKind } from "../../mobile/contracts";
import { useRead } from "../../mobile/hooks";
import { sessionTimeLabel } from "../../mobile/History";
import type { Connection, Destination, Lists } from "./clients";

type Source = { id: string; name: string; api: Lists; local: boolean };
type Actions = { select: (id: string, target?: Destination) => void; mark: (id: string, state: Connection) => void };
type Tab = ObjectKind | "running";
const sections: { id: Tab; name: string; icon: IconName }[] = [
  { id: "session", name: "会话", icon: "chat" }, { id: "running", name: "运行中", icon: "terminal" },
  { id: "project", name: "项目", icon: "project" }, { id: "task", name: "任务", icon: "tasks" },
  { id: "agent", name: "智能体", icon: "agent" },
];

async function rows(api: Lists, tab: Tab): Promise<(Destination & { detail?: string })[]> {
  switch (tab) {
    case "agent": return (await api.agents()).map(a => ({ kind: tab, id: a.id, title: a.name, projectId: a.project_id ?? undefined, detail: a.specialty ?? "" }));
    case "project": return (await api.projects()).map(p => ({ kind: tab, id: p.id, title: p.name }));
    case "task": return (await api.tasks()).map(t => ({ kind: tab, id: t.id, title: t.title, detail: t.description }));
    default: return (await (tab === "running" && api.running ? api.running() : api.sessions())).filter(s => tab !== "running" || s.live).map(s => ({
      kind: "session", id: s.id, title: s.title?.trim() || "未命名会话",
      detail: [s.agent, s.live && "运行中", sessionTimeLabel(s.last_activity_at)].filter(Boolean).join(" · "),
    }));
  }
}

function Group({ source, tab, epoch, filter, select, mark }: Actions & {
  source: Source; tab: Tab; epoch: number; filter: string;
}) {
  const { api, id, name } = source;
  const [expanded, setExpanded] = useState(false);
  useEffect(() => setExpanded(false), [filter]);
  const { data, error } = useRead(() => rows(api, tab), epoch,
    e => mark(id, e instanceof MobileError && e.status === 401 ? "unauthorized" : "offline"));
  useEffect(() => { if (data && !error) mark(id, "online"); }, [id, data, error, mark]);
  const visible = data?.filter(item => [name, item.title, item.detail].join(" ").toLowerCase().includes(filter));
  const previewCount = 4;
  return <section className="workspace-group" aria-label={name}>
    <button className="workspace-group-title" onClick={() => select(id)}>
      <Icon name="desktop" /><strong className="truncate">{name}</strong>
      {!error && visible && <span className="muted small">{visible.length}</span>}<Icon name="chevronRight" />
    </button>
    {error ? <button className="btn ghost" onClick={() => select(id)}>连接不可用，查看详情</button> :
      !visible?.length ? <p className="muted">{!data ? "正在读取…" : filter ? "未找到匹配项" : "暂无内容"}</p> :
        <>
          {visible.map((item, index) => <button className="workspace-overview-row" key={item.id}
            data-collapsed={!expanded && index >= previewCount ? true : undefined} onClick={() => select(id, item)}>
            <span className="truncate">{item.title}</span>
            {item.detail && <span className="muted small truncate">{item.detail}</span>}
          </button>)}
          {visible.length > previewCount && <button className="btn small ghost workspace-more"
            aria-expanded={expanded} onClick={() => setExpanded(!expanded)}>
            {expanded ? "收起" : `再显示 ${visible.length - previewCount} 条`}
          </button>}
        </>}
  </section>;
}

export default function Overview({ sources, ...actions }: Actions & { sources: Source[] }) {
  const [tab, setTab] = useState<Tab>("session");
  const [query, setQuery] = useState("");
  const [epoch, setEpoch] = useState(0);
  const [hidden, setHidden] = useState(document.hidden);
  useEffect(() => {
    const tick = () => { if (!document.hidden) setEpoch(v => v + 1); };
    const visibility = () => { setHidden(document.hidden); tick(); };
    const timer = window.setInterval(tick, 10000);
    document.addEventListener("visibilitychange", visibility);
    window.addEventListener("online", tick);
    window.addEventListener("pageshow", tick);
    return () => {
      window.clearInterval(timer);
      document.removeEventListener("visibilitychange", visibility);
      window.removeEventListener("online", tick);
      window.removeEventListener("pageshow", tick);
    };
  }, []);
  return <main className="workspace-overview">
    <div className="workspace-overview-tools">
      <nav aria-label="跨工作区浏览">{sections.map(s => <button key={s.id} className="btn ghost"
        aria-pressed={tab === s.id} onClick={() => { setQuery(""); setTab(s.id); }}><Icon name={s.icon} />{s.name}</button>)}</nav>
      <div className="mobile-search"><Icon name="search" /><input type="search" autoComplete="off" placeholder="搜索全部工作区" aria-label="搜索全部工作区"
        value={query} onChange={e => setQuery(e.target.value)} /></div>
      <button className="btn ghost icon-button" aria-label="刷新列表" title="刷新列表" onClick={() => setEpoch(v => v + 1)}><Icon name="refresh" /></button>
    </div>
    <div className="workspace-groups">
      {!hidden && sources.map(source => <Group key={tab + source.id} {...actions} source={source}
        tab={tab} filter={query.trim().toLowerCase()} epoch={epoch} />)}
    </div>
    {tab === "session" && <p className="muted small">每个工作区最多显示最近 100 条会话</p>}
  </main>;
}
