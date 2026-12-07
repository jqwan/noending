import { api } from "../../api";
import { createReadResource } from "../../hooks/readResource";

export const scheduleTemplates = createReadResource(() => api.listScheduleTemplates());
export const sessionSchedules = createReadResource((sessionId: string) => api.listSessionSchedules(sessionId));
export const agentHeartbeats = createReadResource((agentId: string) => api.listAgentHeartbeats(agentId));
