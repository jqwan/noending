import { notifyDataChanged, EVT_TERMINALS, type Route } from "./routes";
import { sessionPages, sessionTerminals } from "../features/sessions/sessionNavigation";
import { clearMessageDraft } from "../features/sessions/messageDraft";
import { disposeTerminal } from "../features/sessions/terminalCache";
import { viewState } from "../hooks/useViewState";

export const EVT_REMOVED = "noending:removed";
export type RemovedTargets = {
  sessionIds?: readonly string[];
  terminalIds?: readonly string[];
  workstreamIds?: readonly string[];
  projectIds?: readonly string[];
  ideaIds?: readonly string[];
  scheduleTemplateIds?: readonly string[];
  agentTemplateIds?: readonly string[];
  replacement?: Route;
};

// IDs are never reused. Reject late async navigation as well as old history entries.
export const removedTargets = {
  sessions: new Set<string>(), terminals: new Set<string>(),
  workstreams: new Set<string>(), projects: new Set<string>(),
  ideas: new Set<string>(),
  scheduleTemplates: new Set<string>(),
  agentTemplates: new Set<string>(),
};

export function isRemovedRoute(route: Route): boolean {
  switch (route.view) {
    case "session": return removedTargets.sessions.has(route.sessionId);
    case "terminal": return removedTargets.terminals.has(route.terminalId);
    case "workstream": return removedTargets.workstreams.has(route.workstreamId);
    case "project": return removedTargets.projects.has(route.projectId);
    case "idea": return removedTargets.ideas.has(route.ideaId);
    case "schedule-template": return removedTargets.scheduleTemplates.has(route.templateId);
    case "agent-template": return removedTargets.agentTemplates.has(route.templateId);
    case "new-session": return !!route.projectId && removedTargets.projects.has(route.projectId);
    case "skills":
    case "skill": return !!route.projectId && removedTargets.projects.has(route.projectId);
    default: return false;
  }
}

/** Publish only after backend success. Failed deletes/closes leave all UI state intact. */
export function invalidateTargets(targets: RemovedTargets) {
  for (const id of targets.sessionIds ?? []) {
    removedTargets.sessions.add(id);
    clearMessageDraft(id);
    try { localStorage.removeItem(`noending.view.session.${id}.bookmarks`); } catch { /* unavailable */ }
    viewState.delete(`conversation.${id}.position`);
    sessionPages.delete(id);
    sessionTerminals.delete(id);
  }
  for (const id of targets.terminalIds ?? []) {
    removedTargets.terminals.add(id);
    disposeTerminal(id);
  }
  for (const id of targets.workstreamIds ?? []) removedTargets.workstreams.add(id);
  for (const id of targets.projectIds ?? []) removedTargets.projects.add(id);
  for (const id of targets.ideaIds ?? []) removedTargets.ideas.add(id);
  for (const id of targets.scheduleTemplateIds ?? []) removedTargets.scheduleTemplates.add(id);
  for (const id of targets.agentTemplateIds ?? []) removedTargets.agentTemplates.add(id);
  for (const [id, route] of sessionPages) if (isRemovedRoute(route)) sessionPages.delete(id);
  for (const [id, terminalId] of sessionTerminals) if (removedTargets.terminals.has(terminalId)) sessionTerminals.delete(id);
  const prefixes = [
    ...(targets.sessionIds ?? []).map(id => `session.${id}.`),
    ...(targets.workstreamIds ?? []).map(id => `workstream.${id}.`),
    ...(targets.projectIds ?? []).map(id => `project.${id}.`),
  ];
  for (const key of viewState.keys()) {
    if (prefixes.some(prefix => key.startsWith(prefix))) viewState.delete(key);
  }
  window.dispatchEvent(new CustomEvent<RemovedTargets>(EVT_REMOVED, { detail: targets }));
  notifyDataChanged(targets.sessionIds?.length || targets.projectIds?.length ? ["sessions", "projects"] : []);
  if (targets.terminalIds?.length) window.dispatchEvent(new CustomEvent(EVT_TERMINALS));
}
