import { api } from "../../api";
import { createReadResource } from "../../hooks/readResource";

export const workspaceSettingsResource = createReadResource(() => api.getWorkspaceSettings());
export const backgroundSettingsResource = createReadResource(() => api.backgroundStatus());
