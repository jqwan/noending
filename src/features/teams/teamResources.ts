import { api } from "../../api";
import { createReadResource } from "../../hooks/readResource";
import type { RoleTemplate, Team } from "../../types";

export const teamCatalogResource = createReadResource(() => api.listTeams());
export const roleTemplateCatalogResource = createReadResource(() => api.listRoleTemplates());
export const teamResource = createReadResource(id => api.getTeam(id));
export const roleTemplateResource = createReadResource(id => api.getRoleTemplate(id));
export const teamAgentsResource = createReadResource(() => api.listTeamAgents());
export const teamProjectCardsResource = createReadResource(() => api.listProjectCards());

export function rememberTeam(team: Team) {
  teamResource.set(team.id, team);
  const catalog = teamCatalogResource.get("catalog");
  if (catalog) teamCatalogResource.set("catalog", {
    ...catalog, teams: [...catalog.teams.filter(item => item.id !== team.id), team]
      .sort((a, b) => a.name.localeCompare(b.name)),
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

export function forgetTeam(id: string) {
  teamResource.set(id, null);
  const catalog = teamCatalogResource.get("catalog");
  if (catalog) teamCatalogResource.set("catalog", { ...catalog, teams: catalog.teams.filter(item => item.id !== id) });
}

export function forgetRoleTemplate(id: string) {
  roleTemplateResource.set(id, null);
  const catalog = roleTemplateCatalogResource.get("catalog");
  if (catalog) roleTemplateCatalogResource.set("catalog", {
    ...catalog, templates: catalog.templates.filter(item => item.id !== id),
  });
}
