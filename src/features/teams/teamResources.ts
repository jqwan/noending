import { api } from "../../api";
import { useRefreshSignal } from "../../components/common";
import { createReadResource } from "../../hooks/readResource";
import { useResourceRead } from "../../hooks/useResourceRead";
import type { Team } from "../../types";

export const teamCatalogResource = createReadResource(() => api.listTeams());
export const teamResource = createReadResource(id => api.getTeam(id));
export const teamAgentsResource = createReadResource(() => api.listTeamAgents());

export function useWorkspaceTeam(enabled = true) {
  const catalog = useResourceRead(teamCatalogResource, "catalog", enabled);
  useRefreshSignal(() => { if (enabled) catalog.retry(); });
  return { ...catalog, team: catalog.value?.teams[0] };
}

export function useTeamAgents(enabled: boolean) {
  const agents = useResourceRead(teamAgentsResource, "agents", enabled);
  useRefreshSignal(() => { if (enabled) agents.retry(); });
  return agents;
}

export function rememberTeam(team: Team) {
  teamResource.set(team.id, team);
  teamCatalogResource.set("catalog", {
    teams: [team], unreadable_teams: teamCatalogResource.get("catalog")?.unreadable_teams ?? [],
  });
}
