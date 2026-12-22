import { api } from "../../api";
import { createReadResource } from "../../hooks/readResource";
import type { AgentTemplate } from "../../types";

export const agentTemplateCatalog = createReadResource(() => api.listAgentTemplates());

export function changeAgentTemplateCatalog(id: string, template?: AgentTemplate) {
  const catalog = agentTemplateCatalog.get("catalog");
  if (!catalog) return;
  const templates = catalog.templates.filter(item => item.id !== id);
  if (template) templates.push(template);
  templates.sort((a, b) => a.name.localeCompare(b.name) || a.id.localeCompare(b.id));
  agentTemplateCatalog.set("catalog", { ...catalog, templates });
}
