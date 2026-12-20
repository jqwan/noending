import { useMemo } from "react";
import { api } from "../../api";
import { removedTargets } from "../../app/removedTargets";
import { affectsSidebar, EVT_SYNCED } from "../../app/routes";
import { createLiveReadResource } from "../../hooks/liveReadResource";
import type { ProjectCardData } from "../../types";
import { linkedKey, useLinked, type LinkedSource } from "./linked";

export const projectCards = createLiveReadResource(() => api.listProjectCards(), [
  { name: EVT_SYNCED, affects: event => affectsSidebar(event, "projects") },
]);

type Member = { id: string; name: string; device?: string; origin?: string };
type Group = { id: string; name: string; members: Member[] };

// Only presentation and filtering use this index. Every action keeps the
// original project/session and origin, even when two IDs or names coincide.
export function repositoryGroups(local: ProjectCardData[], sources: LinkedSource[]) {
  const buckets = new Map<string, Member[]>();
  function add(key: string | null | undefined, member: Member) {
    if (typeof key !== "string" || !/^[a-f0-9]{64}$/.test(key)) return;
    const bucket = buckets.get(key) ?? [];
    bucket.push(member);
    buckets.set(key, bucket);
  }
  for (const p of local) {
    if (p.visibility === "normal" && !p.is_agent && !removedTargets.projects.has(p.id))
      add(p.repository_key, { id: p.id, name: p.name });
  }
  for (const source of sources) {
    const agents = new Set(source.agents.map(a => a.project_id));
    for (const p of source.projects) if (!agents.has(p.id)) {
      add(p.repository_key, { id: linkedKey(source.origin, p.id), name: p.name, device: source.name, origin: source.origin });
    }
  }
  const index = new Map<string, Group>();
  for (const members of buckets.values()) {
    if (new Set(members.map(m => m.origin)).size < 2) continue;
    // A stable local name wins over remote aliases regardless of arrival order.
    members.sort((a, b) => Number(!!a.origin) - Number(!!b.origin) || a.id.localeCompare(b.id));
    const group = { id: members[0].id, name: members[0].name, members };
    for (const member of members) index.set(member.id, group);
  }
  function key(id: string) { return index.get(id)?.id ?? id; }
  function aliases(id?: string | null) {
    return id ? index.get(id)?.members.map(m => m.name).join(" ") ?? "" : "";
  }
  function options(local: { id: string; name: string }[], peers: { ref_id: string; title: string; name: string }[]) {
    const choices = new Map<string, string>();
    for (const p of local) choices.set(p.id, p.name);
    for (const p of peers) choices.set(p.ref_id, p.title + " · " + p.name);
    const grouped = new Map<string, string>();
    for (const [id, label] of choices) {
      const group = index.get(id);
      grouped.set(key(id), group ? [...new Set(group.members.map(m => m.name))].join(" / ") : label);
    }
    return [...grouped.entries()];
  }
  return { index, key, aliases, options };
}

export type RepositoryGroups = ReturnType<typeof repositoryGroups>;
export function useRepositoryGroups(enabled = true, local?: ProjectCardData[]) {
  const sources = useLinked();
  const { value } = projectCards.useValue(enabled && !local && sources.some(s => s.projects.some(p => p.repository_key)));
  return useMemo(() => repositoryGroups(local ?? value ?? [], enabled ? sources : []), [enabled, local, value, sources]);
}
