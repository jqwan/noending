import { api } from "../../api";
import { createReadResource } from "../../hooks/readResource";
import type { ProjectCardData } from "../../types";

export const agentBoardProfilesResource = createReadResource(() => api.listAgentBoardProfiles());

export const projectCardsCache = {
  cards: null as ProjectCardData[] | null,
};

export function clearProjectCardsCache() {
  projectCardsCache.cards = null;
}
