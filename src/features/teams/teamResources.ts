import { api } from "../../api";
import { useRefreshSignal } from "../../components/common";
import { createReadResource } from "../../hooks/readResource";
import { useResourceRead } from "../../hooks/useResourceRead";
import type { TargetTeamPositionKind, Team } from "../../types";

export const teamCatalogResource = createReadResource(() => api.listTeams());
export const teamResource = createReadResource(id => api.getTeam(id));
export const teamAgentsResource = createReadResource(() => api.listTeamAgents());

/** 负责人标题使用团队自定义名称，有任命时才需要成员姓名。 */
export function prepareAppointment(kind: TargetTeamPositionKind, targetId: string, expanded: boolean) {
  const names = () => {
    const team = teamCatalogResource.get("catalog")?.teams[0];
    const position = team?.positions.find(item => item.kind === kind && item.target_id === targetId);
    if (expanded && position?.members.length) return teamAgentsResource.ensure("agents");
  };
  const catalog = teamCatalogResource.ensure("catalog");
  return catalog ? catalog.then(names) : names();
}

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
