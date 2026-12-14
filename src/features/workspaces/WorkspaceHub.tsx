import { useCallback, useEffect, useRef, useState, type ReactNode } from "react";
import { mobileApi } from "../../mobile/api";
import type { MobileApi } from "../../mobile/contracts";
import MobileApp, { createMemory, resetMemory, type WorkspaceMemory } from "../../mobile/MobileApp";
import { normalizeOrigin, type ClientProvider, type Connection, type Destination } from "./clients";
import Overview from "./Overview";
import WorkspaceSwitcher from "./WorkspaceSwitcher";
import "../../mobile/mobile.css";
import "./workspaces.css";

const key = "noending.workspaces.v1";
function savedOrigins() {
  const values = new Set<string>();
  try {
    const stored = JSON.parse(localStorage.getItem(key) ?? "[]");
    if (Array.isArray(stored)) for (const value of stored) {
      try { values.add(normalizeOrigin(value)); } catch { /* skip invalid entries */ }
    }
  } catch { /* private browsing */ }
  return [...values];
}

type Local = { picker: ReactNode; visible: boolean; destination?: Destination };
type Props = {
  provider: ClientProvider;
  renderLocal?: (local: Local) => ReactNode;
  windowControls?: ReactNode;
  original?: MobileApi;
  initialCode?: string;
};

export default function WorkspaceHub({ provider, renderLocal, windowControls, initialCode, original = mobileApi }: Props) {
  const desktop = !!renderLocal;
  const [origins, setOrigins] = useState(savedOrigins);
  const [active, setActive] = useState(() => {
    if (initialCode) return "local";
    try {
      const saved = localStorage.getItem(key + ".view");
      if (saved && (saved === "all" || origins.includes(saved))) return saved;
    } catch { /* no storage */ }
    return "local";
  });
  const [hosts, setHosts] = useState<string[]>([]);
  const [states, setStates] = useState<Record<string, Connection>>({});
  const [destination, setDestination] = useState<Destination>();
  const clients = useRef(new Map<string, MobileApi>());
  const memories = useRef(new Map<string, WorkspaceMemory>());
  const refreshSeq = useRef(0);
  function client(id: string) {
    if (id === "local") return original;
    if (!clients.current.has(id)) clients.current.set(id, provider.connect(id));
    return clients.current.get(id)!;
  }
  function memory(id: string) {
    if (!memories.current.has(id)) memories.current.set(id, createMemory());
    return memories.current.get(id)!;
  }
  const mark = useCallback((id: string, state: Connection) => {
    setStates(prev => prev[id] === state ? prev : { ...prev, [id]: state });
    if (state === "unauthorized" || state === "pending") {
      const previous = memories.current.get(id);
      if (previous) resetMemory(previous, id === "local" ? undefined : id);
    }
  }, []);
  const onState = useCallback((state: Connection) => mark(active, state), [active, mark]);

  const workspaces = ["local", ...origins].map(id => {
    const local = desktop && id === "local";
    const origin = id === "local" ? local ? "" : location.origin : id;
    const name = local ? "本机" : new URL(origin).hostname.replace(/\.ts\.net$/, "");
    const state: Connection = local ? "online" : states[id] ?? "checking";
    return { id, name, origin, state, local };
  });

  function refresh() {
    const seq = ++refreshSeq.current;
    const discover = desktop ? provider.discover : client(active === "all" ? "local" : active).hosts;
    void discover?.().then(result => {
      if (seq === refreshSeq.current) setHosts(result.filter(h => h !== location.origin && !origins.includes(h)));
    }).catch(() => { if (seq === refreshSeq.current) setHosts([]); });
    for (const { id, local } of workspaces) {
      if (local || id === active) continue;
      void client(id).status().then(s => {
        if (seq === refreshSeq.current) mark(id, s.authorized ? "online" : s.pairing_state === "pending" ? "pending" : "unauthorized");
      }).catch(() => { if (seq === refreshSeq.current) mark(id, "offline"); });
    }
  }
  useEffect(() => () => { refreshSeq.current++; }, []);
  function select(id: string, target?: Destination) {
    refreshSeq.current++;
    if (target) {
      if (desktop && id === "local") setDestination(target);
      else memory(id).route = target;
    }
    setActive(id);
    try { localStorage.setItem(key + ".view", id); } catch { /* session only */ }
  }
  async function add(value: string, name: string, code: string) {
    const id = normalizeOrigin(value);
    if (origins.includes(id)) throw new Error("已连接该地址。");
    const next = [...origins, id];
    await client(id).pair(code, name);
    try { localStorage.setItem(key, JSON.stringify(next)); }
    catch (error) { await provider.forget(id); throw error; }
    setOrigins(next);
    mark(id, "pending");
    select(id);
  }
  async function forget(id: string) {
    if (!origins.includes(id)) return;
    refreshSeq.current++;
    const next = origins.filter(x => x !== id);
    await provider.forget(id);
    localStorage.setItem(key, JSON.stringify(next));
    clients.current.delete(id);
    mark(id, "unauthorized");
    memories.current.delete(id);
    setOrigins(next);
    if (id === active) select("local");
  }
  const picker = <WorkspaceSwitcher key={active} workspaces={workspaces} activeId={active} hosts={hosts}
    compact={desktop && active === "local"} onSelect={select} onRefresh={refresh} onAdd={add} onForget={forget} />;
  const localVisible = desktop && active === "local";
  return <>
    {renderLocal?.({ picker: localVisible && picker, visible: localVisible, destination })}
    {!localVisible && <div className={desktop ? "workspace-hub desktop-hub" : "workspace-hub"}>
      <header className="workspace-bar">
        {desktop && <div className="window-drag-region" data-tauri-drag-region />}
        {picker}
        {desktop && <button className="btn ghost small" onClick={() => select("local")}>返回本机</button>}
        {windowControls}
      </header>
      {active === "all" ? <Overview sources={workspaces.map(w => ({ ...w,
        api: w.local ? provider.local! : client(w.id) }))} select={select} mark={mark} /> :
        <MobileApp key={active} initialCode={active === "local" ? initialCode : undefined} desktop={desktop} api={client(active)} memory={memory(active)} onState={onState} />}
    </div>}
  </>;
}
