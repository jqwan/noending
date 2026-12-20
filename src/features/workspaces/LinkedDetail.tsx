import { useMemo, useState } from "react";
import type { LinkedRoute, Route } from "../../app/routes";
import AgentToolIcon from "../../components/AgentToolIcon";
import { Field, submitMessageOnEnter } from "../../components/common";
import { DetailLayout, DetailPanelProvider } from "../../components/DetailLayout";
import { DetailFields, DetailIdentifiers, DetailSection } from "../../components/DetailSection";
import Icon from "../../components/Icon";
import EmptyState from "../../components/EmptyState";
import PageHeader from "../../layout/PageHeader";
import MobileApp from "../../mobile/MobileApp";
import type { ConversationMessage, Session } from "../../mobile/contracts";
import type { AgentTool } from "../../types";
import SessionMessage from "../sessions/SessionMessage";
import { agentDisplayLabel, formatDateTime, sessionDisplayTitle } from "../sessions/sessionDisplay";
import type { Destination } from "./clients";
import { DeviceMark, useLinked, type LinkedSource } from "./linked";

const labels = { session: "会话", project: "项目", task: "任务", agent: "智能体" };
const icons = { session: "chat", project: "project", task: "tasks", agent: "spark" } as const;

function LinkedSessionPanel({ session, source, open }: {
  session: Session; source: LinkedSource; open: (next: Destination) => void;
}) {
  const project = source.projects.find(p => p.id === session.project_id);
  return <>
    <DetailSection sectionId="properties" label="会话信息" title={<><Icon name="info" />会话信息</>}>
      <DetailFields>
        <Field label="运行工具">{agentDisplayLabel(session.agent as AgentTool)}</Field>
        <Field label="项目">{project ? <button type="button" className="link"
          onClick={() => open({ kind: "project", id: project.id, title: project.name })}>{project.name}</button>
          : session.project_id ? "未知项目" : "无项目"}</Field>
        {session.started_at && <Field label="创建时间">{formatDateTime(session.started_at)}</Field>}
        <Field label="最近活动">{formatDateTime(session.last_conversation_at ?? session.last_activity_at)}</Field>
      </DetailFields>
    </DetailSection>
    <DetailIdentifiers>
      <Field label="会话 ID" copyValue={session.id}>{session.id}</Field>
      <Field label="工作区">{source.origin}</Field>
    </DetailIdentifiers>
  </>;
}

export default function LinkedDetail({ route, navigate }: { route: LinkedRoute; navigate: (next: Route) => void }) {
  const { origin, target } = route;
  const source = useLinked().find(s => s.origin === origin);
  const [connection, setConnection] = useState<HTMLDivElement | null>(null);
  const [navigation, setNavigation] = useState<HTMLDivElement | null>(null);
  const detail = target.kind === "session" && !!target.id;
  const session = detail ? source?.sessions.find(s => s.id === target.id) : undefined;
  const agent = session?.agent as AgentTool | undefined;
  const desktop = useMemo(() => ({
    target, directory: source?.grant ? { grant: source.grant, sessions: source.sessions } : undefined,
    open: (next: Destination) => navigate({ view: "linked", origin, target: next }),
    navigation, onGrantChange: source?.onGrantChange, onMessageKeyDown: submitMessageOnEnter,
    renderMessage: (message: ConversationMessage) => <SessionMessage key={message.ordinal} msg={{
      sequence: message.ordinal, ts: message.ts, content: message.content, turnFinal: true,
      role: message.role === "user" ? "user" : "assistant",
      who: message.role === "user" ? "用户" : agent ? agentDisplayLabel(agent) : "智能体",
    }} />,
  }), [navigate, origin, target, source, navigation, agent]);
  if (!source) return <div className="main"><EmptyState title="此工作区已移除" hint="可在左下角的互联工作区中重新添加。" /></div>;
  const content = <MobileApp desktop={desktop} memory={source.memory} api={source.api} connectionSlot={connection} />;
  const title = session ? sessionDisplayTitle(session.title)
    : source.state === "online" && !detail && target.title ? target.title : labels[target.kind];
  return <DetailPanelProvider kind="session" enabled={detail} temporaryDrawer>
    <div className={detail ? "main fill linked-detail detail-page" : "main fill linked-detail"}>
      <PageHeader title={title} icon={agent ? <AgentToolIcon agent={agent} size={18} /> : <Icon name={icons[target.kind]} />}
        navigation={detail && <div className="session-navigation" ref={setNavigation} />}
        actions={<><DeviceMark {...source} /><div className="linked-connection" ref={setConnection} /></>} />
      {detail ? <DetailLayout mainClassName="detail-main-conversation" panel={session
        ? <LinkedSessionPanel session={session} source={source} open={desktop.open} /> : null}>
        {content}
      </DetailLayout> : content}
    </div>
  </DetailPanelProvider>;
}
