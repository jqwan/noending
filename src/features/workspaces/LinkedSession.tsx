import { useEffect, useLayoutEffect, useRef, useState } from "react";
import type { Route } from "../../app/routes";
import AgentToolIcon from "../../components/AgentToolIcon";
import { Field, Modal } from "../../components/common";
import { DetailLayout, DetailPanelProvider } from "../../components/DetailLayout";
import { DetailIdentifiers, DetailLoading } from "../../components/DetailSection";
import Icon from "../../components/Icon";
import Notice from "../../components/Notice";
import PageActionMenu from "../../components/PageActionMenu";
import { PopupMenuItem } from "../../components/PopupMenu";
import { showToast } from "../../components/Toast";
import PageHeader from "../../layout/PageHeader";
import { AccessView, useWorkspaceConnection } from "../../mobile/MobileApp";
import { useRead } from "../../mobile/hooks";
import { useIntent } from "../../mobile/intent";
import type { MobileApi, Session } from "../../mobile/contracts";
import type { AgentTool } from "../../types";
import SessionDispatchField from "../sessions/SessionDispatchField";
import { SessionProperties } from "../sessions/SessionDetailPanel";
import TerminalActivityIndicator from "../sessions/TerminalActivityIndicator";
import { terminalActivityLabel } from "../sessions/terminalActivity";
import { reconcileEchoes, type Echo } from "../sessions/useChatTurn";
import SessionSearchButton from "../sessions/SessionSearchButton";
import { SessionPageButtons } from "../sessions/SessionSubpageTabs";
import { agentDisplayLabel, sessionDisplayTitle } from "../sessions/sessionDisplay";
import type { Destination } from "./clients";
import { DeviceMark, type LinkedSource } from "./linked";
import { SplitButton, useConversationPane } from "../../app/conversationPanes";
import ChatWork from "../sessions/ChatWork";
import { ChatDraftProvider } from "../sessions/ChatDraft";
import LinkedConversation from "./LinkedConversation";
import { LinkedComposer, LinkedMailbox } from "./LinkedMailbox";
import { SessionTaskWorkList } from "../sessions/SessionTaskWorkPanel";

type Props = { source: LinkedSource; id: string; target: Destination; navigate: (route: Route) => void };
type Connection = ReturnType<typeof useWorkspaceConnection>;

function Properties({ session, source, open, api, online, onError }: {
  api: MobileApi; online: boolean; onError: (error: unknown) => void;
  session: Session; source: LinkedSource; open: (next: Destination) => void;
}) {
  const project = source.projects.find(p => p.id === session.project_id);
  const agent = source.agents.find(a => a.project_id && a.project_id === session.project_id);
  const projectTarget = agent ? { kind: "agent" as const, id: agent.id, title: agent.name }
    : project && { kind: "project" as const, id: project.id, title: project.name };
  return <>
    <SessionProperties session={session}>
      <Field label="运行工具">{agentDisplayLabel(session.agent as AgentTool)}</Field>
      <SessionDispatchField key={session.id} id={session.id} remote={api} online={online} onError={onError} revision={session.live ? session.activity?.revision ?? 0 : -1} />
      <Field label="项目">{projectTarget ? <button type="button" className="link"
        onClick={() => open(projectTarget)}>{projectTarget.title}</button>
        : <span className="small muted">{session.project_id ? "项目信息暂不可用" : "无关联项目"}</span>}</Field>
    </SessionProperties>
    <DetailIdentifiers label="标识与统计">
      <Field label="会话 ID" copyValue={`NoEnding ID：${session.id}`} copyTitle="复制会话 ID"><span className="mono">{session.id}</span></Field>
    </DetailIdentifiers>
  </>;
}

function OperationStatus({ intents, online }: { intents: ReturnType<typeof useIntent>; online: boolean }) {
  const [confirm, setConfirm] = useState(false);
  const { phase, record, notice } = intents;
  const discardable = phase === "missing" || phase === "interrupted";
  if (!notice || phase === "sending" && record) return null;
  return <Notice tone="warning" role="status">
    {notice}
    {!record ? <button className="btn ghost small" onClick={intents.dismissNotice}>关闭</button> : <>
      <button className="btn small" disabled={!online || phase === "checking"} onClick={() => void intents.check()}>查询回执</button>
      {phase === "missing" && intents.retryable && <button className="btn small" disabled={!online} onClick={intents.retry}>重试原请求</button>}
      {discardable && <button className="btn small" onClick={() => setConfirm(true)}>结束待确认</button>}
      {confirm && discardable && <Modal title="结束待确认操作？" onClose={() => setConfirm(false)}>
        <p>请先在信箱或会话里核对结果。</p>
        <button className="btn" onClick={() => setConfirm(false)}>取消</button>
        <button className="btn primary" onClick={() => { setConfirm(false); intents.discard(); }}>结束待确认</button>
      </Modal>}
    </>}
  </Notice>;
}

function SessionContent({ source, id, target, navigate, access }: Props & { access: Connection }) {
  const { bound: api, epoch, online, reconnect, onError, connection, status } = access;
  const { origin, memory } = source;
  const pane = useConversationPane();
  const [revision, setRevision] = useState(0);
  const [taskRetry, setTaskRetry] = useState(0);
  const work = useRead(() => api.sessionTaskWork(id), epoch + revision + taskRetry, onError);
  const update = () => { setRevision(n => n + 1); source.refresh?.(); };
  const intents = useIntent(api, epoch, online, onError, update, id);
  const { data, error } = useRead(async () => {
    const current = await api.session(id);
    if (current.id !== id) throw new Error("远程会话身份不匹配");
    return current;
  }, epoch + revision, onError);
  const listed = source.sessions.find(s => s.id === id);
  const session = data ? { ...listed, ...data } : listed;
  const title = sessionDisplayTitle(session?.title ?? target.title);
  const agent = session?.agent as AgentTool | undefined;
  const open = (next: Destination) => navigate({ view: "linked", origin, target: next });
  const select = (entry: Destination["entry"]) => open({ kind: "session", id, title, entry });
  const [initial] = useState(() => memory.pages.get(id) ?? "conversation");
  const capability = data ?? listed;
  const chat = !!capability && !capability.archived_at && (capability.live || capability.can_resume === true);
  const messageAnchor = target.messageAnchor?.grant && target.messageAnchor.grant !== status?.device_id ? undefined : target.messageAnchor;
  const preferred = messageAnchor ? "conversation" : target.entry ?? (chat ? "conversation" : initial);
  const detail = preferred === "detail" || preferred === "mailbox";
  const page = detail ? "detail" : "conversation";
  const disabled = !online || !data || !!error || !!session?.archived_at || memory.grant !== status?.device_id;
  const [echoes, setEchoes] = useState<Echo[]>([]);
  const sentAt = useRef<number>();
  const request = intents.record;
  useLayoutEffect(() => {
    if (request?.action === "message" && request.target === id) {
      sentAt.current = memory.readings.get(id)?.page.tail_ordinal ?? 0;
    }
  }, [request, memory, id]);
  const oldest = echoes[0]?.time;
  useEffect(() => {
    if (oldest === undefined) return;
    const timer = window.setTimeout(() => {
      setEchoes(current => current.filter(e => e.time > oldest));
    }, Math.max(0, oldest + 120000 - Date.now()));
    return () => window.clearTimeout(timer);
  }, [oldest]);
  useLayoutEffect(() => {
    if (memory.grant === status?.device_id && data) memory.pages.set(id, page);
  }, [memory, id, page, data, status?.device_id]);
  const completed = intents.completed;
  const handled = useRef<string>();
  useEffect(() => {
    if (!completed || handled.current === completed.request_id || memory.grant !== status?.device_id) return;
    handled.current = completed.request_id;
    if (completed.action === "resume") {
      showToast("原会话接续请求已确认");
    } else {
      const key = (completed.action === "send" ? "mail:" : "message:") + completed.target;
      const text = memory.sent.get(key);
      if (completed.action === "message" && text && completed.target === id) {
        const history = memory.readings.get(id)?.page;
        const echo = { text, after: sentAt.current ?? history?.tail_ordinal ?? 0, time: Date.now() };
        // History can arrive before a delayed acknowledgement.
        if (reconcileEchoes([echo], history?.messages ?? []).length) {
          setEchoes(current => [...current, echo]);
        }
      }
      if (memory.drafts.get(key) === text) memory.drafts.delete(key);
      memory.sent.delete(key);
      showToast(completed.action === "send" ? "信件已送达会话信箱" : "消息已提交");
    }
    intents.dismissNotice();
  }, [completed]);

  const props = { id, api, epoch: epoch + revision, online, onError, memory, agent };
  const mailbox = <LinkedMailbox {...props} source={source} intents={intents} disabled={disabled} open={open} />;
  const sending = request?.target === id && intents.phase === "sending";
  const waiting = session?.live && session.activity?.state === "waiting";
  const activity = sending ? session?.live ? "正在发送…" : "正在接续并发送…"
    : !session?.live || !session.activity || ["idle", "completed"].includes(session.activity.state) ? null
    : waiting ? "需要在会话所在电脑确认" : terminalActivityLabel(session);
  return <DetailPanelProvider kind={detail ? "session" : "terminal"} temporaryDrawer forceDrawer={pane.split}>
    <div className="main fill detail-page">
      <PageHeader title={title} icon={agent ? <AgentToolIcon agent={agent} size={18} /> : <Icon name="chat" />}
        navigation={<div className="session-navigation">
          <SessionPageButtons chat={chat} page={page} onConversation={() => select("conversation")} onDetail={() => select("detail")} />
        </div>}
        actions={<>
          <DeviceMark {...source} />
          <SplitButton />
          <SessionSearchButton shortcut={!detail} sessionId={id} origin={origin} navigate={navigate} />
          <PageActionMenu>
            <PopupMenuItem role="menuitem" onClick={() => select("mailbox")}><Icon name="inbox" />信箱</PopupMenuItem>
            <PopupMenuItem role="menuitem" onClick={reconnect}><Icon name="refresh" />重新检测</PopupMenuItem>
          </PageActionMenu>
        </>} />
      <DetailLayout
        mainClassName={detail ? "" : "detail-main-conversation"}
        panel={session ? <>
          {detail ? <Properties session={session} source={source} open={open} api={api} online={online && !!data && !error && memory.grant === status?.device_id} onError={onError} /> : mailbox}
          {online && (work.error ? <Notice>{work.error}
            <button type="button" className="btn small" onClick={() => setTaskRetry(n => n + 1)}>重试</button></Notice>
            : work.data && <SessionTaskWorkList rows={work.data}
              open={task => open({ kind: "task", id: task.task_id, title: task.title })} />)}
        </> : null}>
        {connection === "offline" && <Notice tone="warning" role="status"><span>暂时无法连接电脑</span>
          <button className="btn small ghost" onClick={reconnect}>重新连接</button></Notice>}
        {error && online && <Notice>{error} <button className="btn small ghost" onClick={update}>重试</button></Notice>}
        <OperationStatus intents={intents} online={online} />
        <ChatDraftProvider enabled={!detail && chat && !!session}>
        {detail ? mailbox
          : <LinkedConversation {...props} origin={origin} navigate={navigate} anchor={messageAnchor} chat={chat} echoes={echoes}
            settled={online && (!session?.live || ["completed", "idle"].includes(session.activity?.state ?? ""))}
            onHistory={(messages, rewritten) => setEchoes(current => rewritten ? [] :
              current.length ? reconcileEchoes(current, messages) : current)} />}
        {!detail && chat && !disabled && !work.error && <ChatWork rows={work.data}
          open={task => open({ kind: "task", id: task.task_id, title: task.title })} />}
        {!detail && chat && session && <LinkedComposer source={source} id={id} intents={intents} disabled={disabled || !!waiting}
          activity={online && !error && activity && <div className="chat-activity small muted">
            {session.live && <span aria-hidden="true"><TerminalActivityIndicator terminal={session} /></span>}
            <span role="status">{activity}</span>
          </div>} />}
        </ChatDraftProvider>
      </DetailLayout>
    </div>
  </DetailPanelProvider>;
}

export default function LinkedSession(props: Props) {
  const { source, id } = props;
  const access = useWorkspaceConnection(source.api, source.memory, source.onGrantChange);
  const { status, online, reconnect, connection } = access;
  if (status?.authorized && status.device_id && status.device_id === source.memory.grant && source.api.forDevice)
    return <SessionContent {...props} access={access} key={JSON.stringify([status.device_id, id])} />;
  // Only show data retained during this grant. A new or denied grant clears it.
  const { memory } = source;
  const cached = connection === "offline" && memory.grant && memory.readings.has(id)
    ? source.api.forDevice?.(memory.grant) : undefined;
  if (cached) return <DetailPanelProvider kind="session" enabled={false}>
    <div className="main fill detail-page">
      <PageHeader title={sessionDisplayTitle(props.target.title)} icon={<Icon name="chat" />} actions={<><DeviceMark {...source} /><SplitButton /></>} />
      <DetailLayout panel={null} mainClassName="detail-main-conversation">
        <Notice tone="warning"><span>暂时无法连接电脑</span><button className="btn small" onClick={reconnect}>重新连接</button></Notice>
        <LinkedConversation key={id} id={id} origin={source.origin} navigate={props.navigate} memory={memory} api={cached} epoch={0} online={false} onError={access.onError} />
      </DetailLayout>
    </div>
  </DetailPanelProvider>;
  return <div className="main fill detail-page">
    <PageHeader title="会话" icon={<Icon name="chat" />} actions={<><DeviceMark {...source} /><SplitButton /></>} />
    {status && !status.authorized ? <AccessView inline api={source.api} status={status} reconnect={reconnect} online={online} />
      : connection === "offline" ? <Notice tone="warning"><span>暂时无法连接电脑</span>
        <button className="btn small" onClick={reconnect}>重新连接</button></Notice> : <DetailLoading>正在连接工作区…</DetailLoading>}
  </div>;
}
