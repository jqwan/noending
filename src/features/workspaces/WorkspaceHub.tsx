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
};

export default function WorkspaceHub({ provider, renderLocal, windowControls, original = mobileApi }: Props) {
  const desktop = !!renderLocal;
  const [origins, setOrigins] = useState(savedOrigins);
  const [active, setActive] = useState(() => {
    try {
      const saved = localStorage.getItem(key + ".view");
      if (saved && (saved === "all" || origins.includes(saved))) return saved;
    } catch { /* no storage */ }
    return "local";
  });
  const [connectionSlot, setConnectionSlot] = useState<HTMLDivElement | null>(null);
  const [searching, setSearching] = useState(false);
  const [discoveryError, setDiscoveryError] = useState(false);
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

  // Keep the network suffix only when two devices share a short name.
  const names = new Map<string, number>();
  for (const url of desktop ? origins : [location.origin, ...origins]) {
    const short = new URL(url).hostname.split(".")[0];
    names.set(short, (names.get(short) ?? 0) + 1);
  }
  const workspaces = ["local", ...origins].map(id => {
    const local = desktop && id === "local";
    const origin = id === "local" ? local ? "" : location.origin : id;
    const host = local ? "" : new URL(origin).hostname;
    const short = host.split(".")[0];
    const name = local ? "本机" : host.endsWith(".ts.net") && names.get(short) === 1 ? short : host;
    const state: Connection = local ? "online" : states[id] ?? "checking";
    return { id, name, origin, state, local };
  });

  function refresh() {
    const seq = ++refreshSeq.current;
    setSearching(true);
    setDiscoveryError(false);
    const discover = desktop ? provider.discover : client(active === "all" ? "local" : active).hosts;
    void (async () => {
      const candidates = await discover?.() ?? [];
      const queue = new Set<string>();
      for (const host of candidates) {
        try {
          const origin = normalizeOrigin(host);
          if (!origins.includes(origin)) queue.add(origin);
        } catch { /* Skip malformed and local addresses. */ }
      }
      if (seq !== refreshSeq.current) return;
      setHosts(previous => previous.filter(host => queue.has(host)));
      const found = new Set<string>();
      // Probe only the marker. Checking status would register every device.
      const jobs = queue.values();
      await Promise.all(Array.from({ length: 4 }, async () => {
        for (const id of jobs) {
          if (seq !== refreshSeq.current) return;
          try {
            const response = await client(id).discover();
            if (seq === refreshSeq.current && response.service === "noending" && response.version === 1) {
              found.add(id);
              setHosts(previous => previous.includes(id) ? previous : [...previous, id].sort());
            }
          } catch { /* Not a reachable NoEnding service. */ }
        }
      }));
      if (seq === refreshSeq.current) setHosts([...found].sort());
    })().catch(() => {
      if (seq === refreshSeq.current) { setDiscoveryError(true); setHosts([]); }
    }).finally(() => {
      if (seq === refreshSeq.current) setSearching(false);
    });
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
  function add(id: string) {
    if (!hosts.includes(id) || origins.includes(id)) return;
    const next = [...origins, id];
    try { localStorage.setItem(key, JSON.stringify(next)); } catch { /* session only */ }
    setOrigins(next);
    setHosts(previous => previous.filter(host => host !== id));
    select(id);
  }
  async function forget(id: string) {
    if (!origins.includes(id)) return;
    refreshSeq.current++;
    const next = origins.filter(x => x !== id);
    setSearching(false);
    localStorage.setItem(key, JSON.stringify(next));
    clients.current.delete(id);
    mark(id, "unauthorized");
    memories.current.delete(id);
    setOrigins(next);
    if (id === active) select("local");
  }
  const picker = <WorkspaceSwitcher key={active} workspaces={workspaces} activeId={active} hosts={hosts} searching={searching} discoveryError={discoveryError}
    compact={desktop && active === "local"} onSelect={select} onRefresh={refresh} onAdd={add} onForget={forget} />;
  const localVisible = desktop && active === "local";
  return <>
    {renderLocal?.({ picker: localVisible && picker, visible: localVisible, destination })}
    {!localVisible && <div className={desktop ? "workspace-hub desktop-hub" : "workspace-hub"}>
      <header className="workspace-bar">
        {desktop && <div className="window-drag-region" data-tauri-drag-region />}
        {picker}
        <div className="workspace-connection" ref={setConnectionSlot} />
        {desktop && <button className="btn ghost small" onClick={() => select("local")}>返回本机</button>}
        {windowControls}
      </header>
      {active === "all" ? <Overview sources={workspaces.map(w => ({ ...w,
        api: w.local ? provider.local! : client(w.id) }))} select={select} mark={mark} /> :
        <MobileApp connectionSlot={connectionSlot} key={active} desktop={desktop} api={client(active)} memory={memory(active)} onState={onState} />}
    </div>}
  </>;
}
