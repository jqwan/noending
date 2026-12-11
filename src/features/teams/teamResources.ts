import { api } from "../../api";
import { useRefreshSignal } from "../../components/common";
import { createReadResource } from "../../hooks/readResource";
import { useResourceRead } from "../../hooks/useResourceRead";
import type { RoleTemplate, Team } from "../../types";

export const teamCatalogResource = createReadResource(() => api.listTeams());
export const roleTemplateCatalogResource = createReadResource(() => api.listRoleTemplates());
export const teamResource = createReadResource(id => api.getTeam(id));
export const roleTemplateResource = createReadResource(id => api.getRoleTemplate(id));
export const teamAgentsResource = createReadResource(() => api.listTeamAgents());

export function useWorkspaceTeam(enabled = true) {
  const catalog = useResourceRead(teamCatalogResource, "catalog", enabled);
  useRefreshSignal(() => { if (enabled) catalog.retry(); });
  return { ...catalog, team: catalog.value?.teams[0] };
}

export function rememberTeam(team: Team) {
  teamResource.set(team.id, team);
  teamCatalogResource.set("catalog", {
    teams: [team], unreadable_teams: teamCatalogResource.get("catalog")?.unreadable_teams ?? [],
  });
}

export function rememberRoleTemplate(template: RoleTemplate) {
  roleTemplateResource.set(template.id, template);
  const catalog = roleTemplateCatalogResource.get("catalog");
  if (catalog) roleTemplateCatalogResource.set("catalog", {
    ...catalog, templates: [...catalog.templates.filter(item => item.id !== template.id), template]
      .sort((a, b) => a.template_name.localeCompare(b.template_name)),
  });
}

export function forgetRoleTemplate(id: string) {
  roleTemplateResource.set(id, null);
  const catalog = roleTemplateCatalogResource.get("catalog");
  if (catalog) roleTemplateCatalogResource.set("catalog", {
    ...catalog, templates: catalog.templates.filter(item => item.id !== id),
  });
}
