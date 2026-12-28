import type { Idea } from "../../types";
import { api } from "../../api";
import { createReadResource } from "../../hooks/readResource";

export const ideaProjects = createReadResource(() => api.listProjectCards());
export const sourceLabel = (idea: Idea) => idea.source_missing ? "会话已移除"
  : idea.source_name?.trim() || (idea.source_session_id ? "会话" : "用户");
export const ideasResource = createReadResource(() => api.listIdeas());
export const recentIdeas = createReadResource(() => api.recentIdeas());

export function updateIdeaCatalog(saved: Idea) {
  const rows = ideasResource.get("catalog") ?? [];
  const previous = rows.find(row => row.id === saved.id);
  ideasResource.set("catalog", [{ ...previous, ...saved }, ...rows.filter(row => row.id !== saved.id)]);
}
