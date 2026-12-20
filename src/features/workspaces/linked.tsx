import { createContext, useContext, useEffect, useMemo, useState, type ReactNode } from "react";
import type { Agent, MobileApi, Project, Session, Status, Task } from "../../mobile/contracts";
import { MobileError } from "../../mobile/contracts";
import { resetMemory, type WorkspaceMemory } from "../../mobile/MobileApp";
import Icon from "../../components/Icon";
import type { Connection } from "./clients";
import "./linked.css";

export type Source = { origin: string; name: string; api: MobileApi; memory: WorkspaceMemory };
type Directory = { sessions: Session[]; projects: Project[]; agents: Agent[]; tasks: Task[] };
export type LinkedSource = Source & Directory & { state: Connection; grant?: string; access?: Status; onGrantChange?: () => void };
const empty: Directory = { sessions: [], projects: [], agents: [], tasks: [] };
const RequestResume = createContext<((enabled: boolean) => void) | null>(null);
export function useLinkedResumeFilter(enabled: boolean) {
  const request = useContext(RequestResume);
  useEffect(() => {
    if (!enabled || !request) return;
    request(true);
    return () => request(false);
  }, [enabled, request]);
}
const Linked = createContext<LinkedSource[]>([]);
export const useLinked = () => useContext(Linked);
export const linkedKey = (origin: string, id: string) => JSON.stringify([origin, id]);

export function DeviceMark({ name, origin, compact }: Pick<Source, "name" | "origin"> & { compact?: boolean }) {
  const label = "来自 " + name;
  return <span className="linked-mark" title={label + " · " + origin} aria-label={label}>
    <Icon name="desktop" />{!compact && <span className="truncate">{name}</span>}
  </span>;
}

// Keep the previous server's first page usable until both computers update.
export async function sessionDirectory(api: MobileApi, cancelled: () => boolean, resume = false): Promise<Session[]> {
  const sessions = new Map<string, Session>();
  for (let offset = 0; !cancelled(); offset += 100) {
    let page: Session[];
    try {
      page = resume ? await api.sessions(undefined, offset || undefined, true)
        : await api.sessions(undefined, offset || undefined);
    }
    catch (error) {
      if (resume && !offset && error instanceof MobileError && error.code === "invalid_arguments")
        return sessionDirectory(api, cancelled, false);
      if (offset && error instanceof MobileError && error.code === "invalid_arguments") break;
      throw error;
    }
    const count = sessions.size;
    for (const session of page) sessions.set(session.id, session);
    if (page.length < 100 || sessions.size === count) break;
  }
  return [...sessions.values()];
}

type Snapshot = { state: Connection; data: Directory; access?: Status; grant?: string };
type Publish = (origin: string, value: Snapshot) => void;
function Reader({ source, publish, resume }: { source: Source; publish: Publish; resume: boolean }) {
  useEffect(() => {
    const { origin, api, memory } = source;
    let disposed = false;
    let pending = false;
    let again = false;
    let timer: number | undefined;
    let generation = 0;
    function clear(state: Connection, access?: Status) {
      if (state === "unauthorized" || state === "pending") resetMemory(memory, origin);
      publish(origin, { state, access, data: empty });
    }
    async function update() {
      window.clearTimeout(timer);
      if (disposed || document.hidden) return;
      if (pending) { again = true; return; }
      pending = true;
      const current = generation;
      const cancelled = () => disposed || current !== generation;
      try {
        const status = await api.status();
        if (cancelled()) return;
        if (!status.authorized || !status.device_id || !api.forDevice) {
          clear(status.pairing_state === "pending" ? "pending" : "unauthorized", status.authorized
            ? { ...status, authorized: false, pairing_state: "none", device_name: null } : status);
          return;
        }
        if (memory.grant && memory.grant !== status.device_id) clear("checking");
        if (memory.grant !== undefined && memory.grant !== status.device_id) resetMemory(memory, origin);
        const bound = api.forDevice(status.device_id);
        memory.grant = status.device_id;
        memory.intentKey = bound.workspaceKey;
        const [sessions, projects, agents, tasks] = await Promise.all([
          sessionDirectory(bound, cancelled, resume), bound.projects(), bound.agents(), bound.tasks(),
        ]);
        if (!cancelled() && memory.grant === status.device_id)
          publish(origin, { state: "online", grant: status.device_id, data: { sessions, projects, agents, tasks } });
      } catch (error) {
        if (!cancelled()) clear(error instanceof MobileError && [401, 403].includes(error.status) ? "unauthorized" : "offline");
      } finally {
        pending = false;
        if (!disposed && !document.hidden) timer = window.setTimeout(update, again ? 0 : 15000);
        again = false;
      }
    }
    const refresh = () => { generation++; void update(); };
    void update();
    window.addEventListener("online", refresh);
    window.addEventListener("pageshow", refresh);
    document.addEventListener("visibilitychange", refresh);
    return () => {
      disposed = true;
      window.clearTimeout(timer);
      window.removeEventListener("online", refresh);
      window.removeEventListener("pageshow", refresh);
      document.removeEventListener("visibilitychange", refresh);
    };
  }, [source, publish, resume]);
  return null;
}

export function LinkedProvider({ sources, children }: { sources: Source[]; children: ReactNode }) {
  const [resume, setResume] = useState(false);
  const [snapshots, setSnapshots] = useState(new Map<string, Snapshot>());
  useEffect(() => {
    setSnapshots(prev => new Map([...prev].filter(([id]) => sources.some(source => source.origin === id))));
  }, [sources]);
  const publish = useMemo<Publish>(() => (origin, next) => setSnapshots(previous => {
    const copy = new Map(previous);
    copy.set(origin, next);
    return copy;
  }), []);
  // The open detail verifies access more frequently than the background directory.
  // Invalidate both the old list and any outstanding reads when its grant changes.
  const [generations, setGenerations] = useState(new Map<string, number>());
  const readers = useMemo(() => sources.map(source => {
    const id = source.origin;
    return { ...source, onGrantChange: () => {
      setSnapshots(previous => {
        const next = new Map(previous);
        next.delete(id);
        return next;
      });
      setGenerations(previous => new Map(previous).set(id, (previous.get(id) ?? 0) + 1));
    } };
  }), [sources]);
  const links = useMemo(() => readers.map(source => {
    const snapshot = snapshots.get(source.origin);
    return { ...source, ...(snapshot?.data ?? empty), grant: snapshot?.grant, access: snapshot?.access, state: snapshot?.state ?? "checking" as const };
  }), [readers, snapshots]);
  return <Linked.Provider value={links}>
    {sources.map(source => <Reader key={linkedKey(source.origin, String(generations.get(source.origin) ?? 0))} source={source} publish={publish} resume={resume} />)}
    <RequestResume.Provider value={setResume}>{children}</RequestResume.Provider>
  </Linked.Provider>;
}
