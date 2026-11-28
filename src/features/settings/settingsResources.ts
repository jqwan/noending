import { api } from "../../api";
import { createReadResource } from "../../hooks/readResource";

export const extractionSettingsResource = createReadResource(() => api.getExtractionSettings());
export const extractionProjectsResource = createReadResource(() => api.listProjectCards());
export const extractionSessionsResource = createReadResource(projectId => api.listSessions(projectId, "codex", "unarchived"));
export const workspaceSettingsResource = createReadResource(() => api.getWorkspaceSettings());
