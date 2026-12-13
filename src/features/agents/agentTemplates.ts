import { api } from "../../api";
import { createReadResource } from "../../hooks/readResource";
import type { AgentFileName, AgentTemplate } from "../../types";

export const agentDocuments: { file: AgentFileName; filename: string }[] = [
  { file: "agents", filename: "AGENTS.md" },
  { file: "soul", filename: "SOUL.md" },
  { file: "heartbeat", filename: "HEARTBEAT.md" },
  { file: "user", filename: "USER.md" },
  { file: "peers", filename: "PEERS.md" },
  { file: "intro", filename: "名片简介" },
];

export const introLimit = 200;

export const agentTemplateCatalog = createReadResource(() => api.listAgentTemplates());

export function changeAgentTemplateCatalog(id: string, template?: AgentTemplate) {
  const catalog = agentTemplateCatalog.get("catalog");
  if (!catalog) return;
  const templates = catalog.templates.filter(item => item.id !== id);
  if (template) templates.push(template);
  templates.sort((a, b) => a.name.localeCompare(b.name) || a.id.localeCompare(b.id));
  agentTemplateCatalog.set("catalog", { ...catalog, templates });
}
