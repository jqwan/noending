import { createElement, Suspense, type ComponentType } from "react";

import { sessionDetailCache } from "../features/sessions/sessionDetailCache";
import { ConversationSelection } from "../features/sessions/ConversationSelection";
import { projectDetailCache } from "../features/projects/projectDetailCache";
import WorkOverview from "../features/overview/WorkOverview";
import type { Route } from "./routes";
import { PageHeaderHost } from "../layout/PageHeader";

/** 渲染与预载共享同一份模块状态，预载完成后首帧可同步渲染。 */
function deferredRoute<P extends object>(load: () => Promise<{ default: ComponentType<P> }>) {
  let component: ComponentType<P> | null = null;
  let pending: Promise<void> | null = null;
  let failure: unknown;
  const preload = (): Promise<void> | undefined => {
    if (component) return;
    if (!pending) {
      failure = undefined;
      pending = load().then(module => { component = module.default; }).catch(error => {
        failure = error; throw error;
      }).finally(() => { pending = null; });
    }
    return pending;
  };
  function View(props: P) {
    if (component) return createElement(component, props);
    if (failure) throw failure;
    throw preload();
  }
  return { View, preload };
}

const modules = {
  "new-session": deferredRoute(() => import("../features/sessions/NewSessionView")),
  linked: deferredRoute(() => import("../features/workspaces/LinkedDetail")),
  "workstreams": deferredRoute(() => import("../features/workstreams/WorkstreamsView")),
  "workstream": deferredRoute(() => import("../features/workstreams/WorkstreamDetailView")),
  "sessions": deferredRoute(() => import("../features/sessions/SessionsView")),
  "session": deferredRoute(() => import("../features/sessions/SessionDetailView")),
  "conversation": deferredRoute(() => import("../features/sessions/SessionConversationView")),
  "terminal": deferredRoute(() => import("../features/sessions/SessionTerminalView")),
  "projects": deferredRoute(() => import("../features/projects/ProjectsView")),
  "templates": deferredRoute(() => import("../features/agents/TemplateBoard")),
  "idea": deferredRoute(() => import("../features/ideas/IdeaDetailView")),
  "schedule-template": deferredRoute(() => import("../features/schedules/ScheduleTemplateDetailView")),
  "agent-template": deferredRoute(() => import("../features/agents/AgentTemplateDetailView")),
  "project": deferredRoute(() => import("../features/projects/ProjectDetail")),
  "settings": deferredRoute(() => import("../features/settings/SettingsView")),
  "agent-tools": deferredRoute(() => import("../features/agent-tools/AgentToolsView")),
  "skills": deferredRoute(() => import("../features/skills/SkillsView")),
  "skill": deferredRoute(() => import("../features/skills/SkillDetailView")),
  "packages": deferredRoute(() => import("../features/packages/PackagesView")),
  "package": deferredRoute(() => import("../features/packages/PackageDetailView")),
};

const NewSessionView = modules["new-session"].View;
const WorkstreamsView = modules["workstreams"].View;
const WorkstreamDetailView = modules["workstream"].View;
const SessionsView = modules["sessions"].View;
const SessionDetailView = modules["session"].View;
const SessionConversationView = modules["conversation"].View;
const SessionTerminalView = modules["terminal"].View;
const ProjectsView = modules["projects"].View;
const TemplateBoard = modules["templates"].View;
const ProjectDetail = modules["project"].View;
const SettingsView = modules["settings"].View;
const AgentToolsView = modules["agent-tools"].View;
const SkillsView = modules["skills"].View;
const SkillDetailView = modules["skill"].View;
const PackagesView = modules["packages"].View;
const PackageDetailView = modules["package"].View;

export function prepareRouteModule(route: Route) {
  if (route.view === "overview") return;
  const key = route.view === "session" && route.entry === "conversation" ? "conversation" : route.view;
  return modules[key].preload();
}

export default function Router({ route, navigate, goBack, actionSeq }: {
  route: Route;
  navigate: (r: Route) => void;
  goBack: (fallback?: Route) => void;
  actionSeq: number;
}) {
  const content = (
    <Suspense fallback={null}>
      {renderRoute(route, navigate, goBack, actionSeq)}
    </Suspense>
  );
  return route.view === "session" || route.view === "terminal" ? <PageHeaderHost>{content}</PageHeaderHost> : content;
}

function renderRoute(
  route: Route,
  navigate: (r: Route) => void,
  goBack: (fallback?: Route) => void,
  actionSeq: number,
) {
  switch (route.view) {
    case "overview":
      return <WorkOverview navigate={navigate} />;
    case "linked":
      return <modules.linked.View key={route.origin} route={route} navigate={navigate} />;
    case "new-session":
      return (
        <NewSessionView
          key={`${route.agent ?? ""}:${route.projectId ?? ""}:${route.preferArchive ?? false}`}
          navigate={navigate}
          agent={route.agent}
          projectId={route.projectId}
          preferArchive={route.preferArchive}
        />
      );
    case "workstreams":
      return (
        <WorkstreamsView
          navigate={navigate}
          action={route.action}
          scope={route.scope}
          actionSeq={actionSeq}
        />
      );
    case "workstream":
      return (
        <WorkstreamDetailView
          key={route.workstreamId}
          initialTitle={route.initialTitle}
          workstreamId={route.workstreamId} itemId={route.itemId} dispatchId={route.dispatchId}
          navigate={navigate}
          goBack={goBack}
        />
      );
    case "sessions":
      return (
        <SessionsView
          navigate={navigate}
          scope={route.scope}
        />
      );
    case "session":
      return route.entry === "conversation" ? (
        <ConversationSelection key={route.sessionId}>
          <SessionConversationView
            key={route.messageAnchor ? route.messageAnchor.requestId : "latest"}
            sessionId={route.sessionId}
            messageAnchor={route.messageAnchor}
            initialTitle={route.initialTitle ?? sessionDetailCache.get(route.sessionId)?.session.title ?? undefined}
            initialTool={route.initialTool ?? sessionDetailCache.get(route.sessionId)?.session.agent}
            initialTotal={route.initialTotal}
            navigate={navigate}
          />
        </ConversationSelection>
      ) : (
        <SessionDetailView
          key={route.sessionId}
          sessionId={route.sessionId}
          initialTitle={route.initialTitle ?? sessionDetailCache.get(route.sessionId)?.session.title ?? undefined}
          initialTool={route.initialTool ?? sessionDetailCache.get(route.sessionId)?.session.agent}
          navigate={navigate}
        />
      );
    case "terminal":
      return (
        <SessionTerminalView
          key={route.terminalId}
          terminalId={route.terminalId}
          initialTitle={route.initialTitle}
          initialTool={route.initialTool}
          initialSessionId={route.initialSessionId}
          navigate={navigate}
        />
      );
    case "projects":
      return <ProjectsView key={route.agentOnly ? "agents" : "projects"} navigate={navigate} scope={route.scope} agentOnly={route.agentOnly} />;
    case "templates":
      return <TemplateBoard key={route.tab} tab={route.tab} navigate={navigate} />;
    case "idea": {
      const View = modules.idea.View;
      return <View key={route.ideaId} ideaId={route.ideaId} initialTitle={route.initialTitle} navigate={navigate} />;
    }
    case "schedule-template": {
      const View = modules["schedule-template"].View;
      return <View key={route.templateId} templateId={route.templateId} initialTitle={route.initialTitle} />;
    }
    case "agent-template": {
      const View = modules["agent-template"].View;
      return <View key={route.templateId} templateId={route.templateId} initialTitle={route.initialTitle} />;
    }
    case "project":
      return <ProjectDetail key={JSON.stringify([route.projectId, route.fileRootId])} projectId={route.projectId} fileRootId={route.fileRootId} initialTitle={route.initialTitle ?? projectDetailCache.get(route.projectId)?.project.name} navigate={navigate} fromAgents={route.fromAgents} />;
    case "agent-tools":
      return <AgentToolsView key={route.agent ?? "overview"} navigate={navigate} initialTool={route.agent} />;
    case "skills":
      return <SkillsView key={route.projectId ?? "user"} initialProjectId={route.projectId} navigate={navigate} />;
    case "skill":
      return <SkillDetailView key={`${route.resourceId}:${route.projectId ?? ""}:${route.workspacePathId ?? ""}`} {...route} navigate={navigate} />;
    case "packages":
      return <PackagesView navigate={navigate} />;
    case "package":
      return <PackageDetailView key={route.packageId} packageId={route.packageId} initialTitle={route.initialTitle} agent={route.agent} navigate={navigate} />;
    case "settings":
      return <SettingsView backgroundRequest={route.action === "background" ? actionSeq : undefined} />;
    default:
      return <div className="main">Unknown view</div>;
  }
}
