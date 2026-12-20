import { useMemo, useState } from "react";
import type { LinkedRoute, Route } from "../../app/routes";
import AgentToolIcon from "../../components/AgentToolIcon";
import { Field, timeAgo } from "../../components/common";
import { DetailLayout, DetailPanelProvider, useDetailPanel } from "../../components/DetailLayout";
import { recentFirst } from "../../components/detailOrder";
import { DetailFields, DetailIdentifiers, DetailList, DetailListRow, DetailLoading, DetailSection } from "../../components/DetailSection";
import EmptyState from "../../components/EmptyState";
import Icon from "../../components/Icon";
import Notice from "../../components/Notice";
import PageHeader from "../../layout/PageHeader";
import { AccessView } from "../../mobile/MobileApp";
import { MobileError, type Agent, type MobileApi, type Project } from "../../mobile/contracts";
import type { AgentTool, ProjectKind } from "../../types";
import { projectKindLabels } from "../projects/projectKind";
import { formatDateTime, sessionDisplayTitle } from "../sessions/sessionDisplay";
import { useLinkedFiles } from "./useLinkedFiles";
import type { Destination } from "./clients";
import { DeviceMark, type LinkedSource } from "./linked";
import LinkedTask from "./LinkedTask";
import LinkedLaunch from "./LinkedLaunch";
import LinkedTerminal from "./LinkedTerminal";
import "./linkedBoards.css";

type Open = (target: Destination) => void;
type Props = { route: LinkedRoute; navigate: (route: Route) => void; source: LinkedSource };
type Detail = {
  source: LinkedSource; open: Open; api: MobileApi; onError: (e: unknown) => void;
};

export default function LinkedBoardDetail({ route: { target }, source, navigate }: Props) {
  const { state } = source;
  const grant = source.grant ?? (state === "offline" ? source.memory.grant : undefined);
  const api = useMemo(() => grant ? source.api.forDevice?.(grant) : undefined, [source.api, grant]);
  const open: Open = target => navigate({ view: "linked", origin: source.origin, target });
  const onError = (error: unknown) => {
    if (error instanceof MobileError && [401, 403].includes(error.status)) source.onGrantChange?.(grant);
  };
  const reconnect = () => source.refresh?.();
  const key = JSON.stringify([grant, target.kind, target.id, target.create]);
  if (api && grant && target.id && (state === "online" || state === "offline")) {
    const props = { source, open, api, onError };
    if (target.kind === "task") {
      const task = source.tasks.find(t => t.id === target.id);
      if (task) return <DetailPanelProvider kind="task" key={key} temporaryDrawer>
        <div className="main detail-page task-detail">
          <PageHeader title={task.title} icon={<Icon name="tasks" />} actions={<DeviceMark {...source} />} />
          <LinkedTask task={task} {...props} />
        </div>
      </DetailPanelProvider>;
    } else {
      const agent = source.agents.find(a => target.kind === "agent" ? a.id === target.id : a.project_id === target.id);
      const id = target.kind === "agent" ? agent?.project_id : target.id;
      const project = source.projects.find(p => p.id === id);
      if (project) return <LinkedProject key={key} project={project} agent={agent} agentView={target.kind === "agent"} create={target.create} {...props} />;
    }
  }
  return <div className="main">
    <PageHeader title={target.kind === "task" ? "任务" : target.kind === "agent" ? "智能体" : "项目"} actions={<DeviceMark {...source} />} />
    {state === "checking" ? <DetailLoading>正在连接工作区…</DetailLoading> :
      source.access && !source.access.authorized ? <AccessView inline api={source.api} status={source.access} online reconnect={reconnect} /> :
        <EmptyState title={state === "offline" ? "暂时无法连接电脑" : "此记录暂不可用"}
          actions={<button className="btn" onClick={reconnect}>重试</button>} />}
  </div>;
}

function FileTab() {
  const panel = useDetailPanel();
  return panel?.files ? <button className="btn ghost small icon-button" title="项目文件" aria-label="项目文件"
    onClick={e => panel.files?.show(e.currentTarget)}><Icon name="folderOpen" /></button> : null;
}

function LinkedProject({ project, source, open, api, agent, agentView, onError, create }: Detail & {
  project: Project; agent?: Agent; agentView: boolean; create?: boolean;
}) {
  const { fileContext, paths, error } = useLinkedFiles(source, project.id);
  const sessions = source.sessions.filter(s => s.project_id === project.id);
  const tasks = source.tasks.filter(t => agentView && agent?.task_ids
    ? agent.task_ids.includes(t.id) : t.project_ids?.includes(project.id));
  const [creating, setCreating] = useState(!!create);
  const terminalKey = "unbound:" + JSON.stringify([source.grant, project.id]);
  const pendingTerminal = source.memory.drafts.get(terminalKey);
  const [terminalId, setTerminalId] = useState("");
  const [actions, setActions] = useState<HTMLSpanElement | null>(null);
  const canLaunch = !agent && project.kind !== "directory_group" && source.access?.allow_terminal_control && !!api.terminalRequest;
  const online = source.state === "online";
  const taskTitle = agentView && agent?.task_ids ? "负责的任务" : "任务";
  if (terminalId && canLaunch) return <div className="main fill detail-page">
    <PageHeader title={project.name} icon={<Icon name="terminal" />} actions={<><DeviceMark {...source} />
      <span ref={setActions} /><button className="btn ghost small" onClick={() => setTerminalId("")}>返回项目</button></>} />
    <LinkedTerminal api={api} terminalId={terminalId} online={online} onError={onError} actions={actions}
      onBound={id => { source.memory.drafts.delete(terminalKey); source.refresh?.(); open({ kind: "session", id, entry: "terminal" }); }} />
  </div>;
  return <DetailPanelProvider kind="project" fileContext={fileContext} temporaryDrawer>
    <div className="main project-detail detail-page">
      <PageHeader title={agentView && agent ? agent.name : project.name} icon={<Icon name={agentView ? "spark" : "project"} />}
        navigation={agent && <div className="settings-seg icon-seg" role="group" aria-label="项目子页">
          <button className={agentView ? "" : "on"} aria-pressed={!agentView} aria-label="项目详情" title="项目详情"
            onClick={() => !agentView || open({ kind: "project", id: project.id, title: project.name })}><Icon name="project" /></button>
          <button className={agentView ? "on" : ""} aria-pressed={agentView} aria-label="智能体详情" title="智能体详情"
            onClick={() => agentView || open({ kind: "agent", id: agent.id, title: agent.name })}><Icon name="spark" /></button>
        </div>} actions={<><DeviceMark {...source} /><FileTab /></>} />
      <DetailLayout panel={<>
        <DetailSection sectionId={agentView ? "agent-archive" : "properties"} label={agentView ? "档案" : "属性"}
          title={<><Icon name={agentView ? "folder" : "info"} />{agentView ? "档案" : "属性"}</>}>
          <DetailFields>
            {agentView && agent ? <Field label="职业专长">{agent.specialty || "暂无说明"}</Field>
              : <Field label="类型与状态"><div className="row detail-field-badges">
                {project.kind && <span className={project.kind === "git" ? "badge accent" : "badge"}>{projectKindLabels[project.kind as ProjectKind]}</span>}
                {agent && <span className="badge accent">智能体</span>}<span className="badge">未归档</span>
              </div></Field>}
            {project.last_activity_at && <Field label="最近活跃时间">{formatDateTime(project.last_activity_at)}</Field>}
          </DetailFields>
        </DetailSection>
        {!agent && <DetailSection sectionId="workspace-paths" label="工作目录" title={<><Icon name="folder" />工作目录（{project.path_count ?? paths?.length ?? 0}）</>}>
          {error ? <Notice>{error}</Notice> : paths?.length ? <DetailList label="工作目录列表">
            {paths.map(p => <DetailListRow key={p.id} title={p.canonical_path} icon={<Icon name="folder" />} />)}
          </DetailList> : <div className="detail-empty">{!source.access?.allow_project_files ? "尚未授权预览项目文件" : paths ? "暂无可预览目录" : "正在读取工作目录…"}</div>}
        </DetailSection>}
        <DetailIdentifiers label="标识与统计">
          <Field label="项目统计">{tasks.length} 个任务 · {sessions.length} 个会话</Field>
          <Field label="项目 ID" copyValue={project.id}>{project.id}</Field>
          {agent && <Field label="智能体 ID" copyValue={agent.id}>{agent.id}</Field>}
        </DetailIdentifiers>
      </>}>
        {!online && <Notice tone="warning">暂时无法连接电脑，正在重试。</Notice>}
        {pendingTerminal && canLaunch && <DetailListRow title="新建会话" icon={<Icon name="terminal" />}
          onOpen={() => setTerminalId(pendingTerminal)}
          meta="查看终端" actions={<button className="btn ghost small icon-button" title="从项目页移除入口" aria-label="从项目页移除入口"
            onClick={() => { source.memory.drafts.delete(terminalKey); source.refresh?.(); }}><Icon name="close" /></button>} />}
        <DetailSection sectionId="tasks" label={taskTitle} title={<><Icon name="tasks" />{taskTitle}（{tasks.length}）</>}>
          {!tasks.length ? <div className="detail-empty">未关联任何任务</div> :
            <DetailList label={taskTitle + "列表"}>{recentFirst(tasks, t => t.updated_at).map(t => <DetailListRow key={t.id} icon={<Icon name="tasks" />}
              title={t.title} onOpen={() => open({ kind: "task", id: t.id, title: t.title })} />)}</DetailList>}
        </DetailSection>
        <DetailSection sectionId="sessions" label="会话" className="project-sessions-section"
          title={<><Icon name="chat" />会话（{sessions.length}）</>}
          actions={canLaunch && <button className="btn ghost icon-button small" disabled={!online} title="新建会话" aria-label="新建会话"
            onClick={() => setCreating(true)}><Icon name="plus" /></button>}>
          <DetailList label="会话列表" compact>
            {!sessions.length && <div className="detail-empty">这个项目下还没有会话。</div>}
            {recentFirst(sessions, s => s.last_activity_at ?? s.started_at).map(s => {
              const title = sessionDisplayTitle(s.title);
              const target = { kind: "session" as const, id: s.id, title };
              return <DetailListRow key={s.id} icon={<AgentToolIcon agent={s.agent as AgentTool} />}
                title={title} meta={timeAgo(s.last_activity_at ?? s.started_at)} onOpen={() => open(target)}
                actions={s.live && source.access?.allow_terminal_control && <button className="btn ghost small icon-button" title="在终端中继续" aria-label={"在终端中继续：" + title}
                  onClick={() => open({ ...target, entry: "terminal" })}><Icon name="terminal" /></button>} />;
            })}
          </DetailList>
        </DetailSection>
      </DetailLayout>
      {creating && canLaunch && <LinkedLaunch project={project} source={source} api={api} onError={onError}
        close={() => setCreating(false)} launched={id => { source.memory.drafts.set(terminalKey, id); setCreating(false); setTerminalId(id); source.refresh?.(); }} />}
    </div>
  </DetailPanelProvider>;
}
