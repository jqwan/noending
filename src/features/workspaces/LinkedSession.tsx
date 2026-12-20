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
import type { Session } from "../../mobile/contracts";
import type { AgentTool } from "../../types";
import { SessionProperties } from "../sessions/SessionDetailPanel";
import SessionSearchButton from "../sessions/SessionSearchButton";
import { SessionPageButtons } from "../sessions/SessionSubpageTabs";
import { agentDisplayLabel, sessionDisplayTitle } from "../sessions/sessionDisplay";
import type { Destination } from "./clients";
import { DeviceMark, type LinkedSource } from "./linked";
import LinkedConversation, { LinkedRecent } from "./LinkedConversation";
import { LinkedComposer, LinkedMailbox } from "./LinkedMailbox";
import LinkedTerminal from "./LinkedTerminal";
import { useLinkedFiles } from "./useLinkedFiles";

type Props = { source: LinkedSource; id: string; target: Destination; navigate: (route: Route) => void };
type Connection = ReturnType<typeof useWorkspaceConnection>;

function Properties({ session, source, open }: {
  session: Session; source: LinkedSource; open: (next: Destination) => void;
}) {
  const project = source.projects.find(p => p.id === session.project_id);
  const agent = source.agents.find(a => a.project_id && a.project_id === session.project_id);
  const projectTarget = agent ? { kind: "agent" as const, id: agent.id, title: agent.name }
    : project && { kind: "project" as const, id: project.id, title: project.name };
  return <>
    <SessionProperties session={session}>
      <Field label="运行工具">{agentDisplayLabel(session.agent as AgentTool)}</Field>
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
  const [actions, setActions] = useState<HTMLSpanElement | null>(null);
  const [managed, setManaged] = useState(false);
  const [permissionHelp, setPermissionHelp] = useState(false);
  const [revision, setRevision] = useState(0);
  const update = () => { setRevision(n => n + 1); source.refresh?.(); };
  const intents = useIntent(api, epoch, online, onError, update);
  const { data, error } = useRead(() => api.session(id), epoch + revision, onError);
  const listed = source.sessions.find(s => s.id === id);
  const session = data ? { ...listed, ...data } : listed;
  const title = sessionDisplayTitle(session?.title ?? target.title);
  const agent = session?.agent as AgentTool | undefined;
  const controlled = !!status?.allow_terminal_control && !!api.terminalRequest && source.access?.allow_terminal_control !== false;
  const { fileContext } = useLinkedFiles(status?.allow_project_files ? source : undefined, session?.project_id, id);
  const open = (next: Destination) => navigate({ view: "linked", origin, target: next });
  const select = (entry: Destination["entry"]) => open({ kind: "session", id, title, entry });
  const [initial] = useState(() => memory.pages.get(id) ?? "conversation");
  const preferred = target.messageAnchor ? "conversation" : target.entry ?? initial;
  const terminal = preferred === "terminal" && controlled && session?.live;
  const detail = preferred === "detail" || preferred === "mailbox";
  const page = terminal ? "terminal" : detail ? "detail" : "conversation";
  const connecting = intents.record?.action === "resume" && intents.record.target === id;
  const disabled = !online || !data || !!error || !!session?.archived_at;
  const label = connecting ? "终端 · 正在连接" : !session?.live ? "在终端中继续"
    : controlled ? "终端 · 已连接" : "终端 · 需要授权";
  const resume = !!session?.can_resume && !session.live && !session.archived_at;
  useLayoutEffect(() => {
    if (memory.grant === status?.device_id && data) memory.pages.set(id, page);
  }, [memory, id, page, data, status?.device_id]);
  useEffect(() => { if (!terminal) setManaged(false); }, [terminal]);

  const resumeToTerminal = useRef(false);
  const completed = intents.completed;
  const handled = useRef<string>();
  useEffect(() => {
    if (!completed || handled.current === completed.request_id || memory.grant !== status?.device_id) return;
    handled.current = completed.request_id;
    if (completed.action === "resume") {
      if (controlled && completed.target === id && resumeToTerminal.current) select("terminal");
      resumeToTerminal.current = false;
      showToast("原会话接续请求已确认");
    } else {
      const key = (completed.action === "send" ? "mail:" : "message:") + completed.target;
      if (memory.drafts.get(key) === memory.sent.get(key)) memory.drafts.delete(key);
      memory.sent.delete(key);
      showToast(completed.action === "message" ? "已提交到终端" : "已保存至信箱");
    }
    intents.dismissNotice();
  }, [completed]);

  const props = { id, api, epoch: epoch + revision, online, onError, memory, agent };
  const mailbox = <LinkedMailbox {...props} source={source} intents={intents} disabled={disabled} open={open} />;
  const showComposer = session && !session.archived_at && (terminal ? managed : !detail && (session.live || resume));
  function startResume(toTerminal: boolean) {
    if (resume && !disabled && intents.start(id, "resume")) resumeToTerminal.current = toTerminal;
  }
  return <DetailPanelProvider kind={terminal ? "terminal" : "session"} temporaryDrawer fileContext={fileContext}>
    <div className="main fill detail-page">
      <PageHeader title={title} icon={agent ? <AgentToolIcon agent={agent} size={18} /> : <Icon name="chat" />}
        navigation={<div className="session-navigation">
          <SessionPageButtons page={page} onConversation={() => select("conversation")} onDetail={() => select("detail")}
            terminal={!session?.archived_at ? {
              label, title: session?.live ? (controlled ? "切回终端" : "查看终端授权说明") : resume ? "在终端中继续" : session?.resume_reason ?? "无法继续此会话",
              live: session?.live && controlled ? true : undefined, connecting,
              disabled: disabled || !!intents.record || (!session?.live && !resume),
              open: () => {
                if (!session?.live) startResume(true);
                else if (controlled) select("terminal");
                else setPermissionHelp(true);
              },
            } : undefined} />
        </div>}
        actions={<>
          <DeviceMark {...source} />
          {terminal && <span ref={setActions} />}
          <SessionSearchButton sessionId={id} origin={origin} navigate={navigate} />
          <PageActionMenu>
            <PopupMenuItem role="menuitem" onClick={() => select("mailbox")}><Icon name="inbox" />信箱</PopupMenuItem>
            <PopupMenuItem role="menuitem" onClick={reconnect}><Icon name="refresh" />重新检测</PopupMenuItem>
          </PageActionMenu>
        </>} />
      {permissionHelp && <Modal title="终端访问" onClose={() => setPermissionHelp(false)}>
        <p>在目标电脑的「设置 → 远程联机 → 设备访问」中，为此设备开启「允许新建会话及终端控制」。如果没有这个选项，请先更新目标电脑上的 NoEnding。</p>
        <button className="btn primary" onClick={() => { setPermissionHelp(false); source.refresh?.(); reconnect(); }}>重新检测</button>
      </Modal>}
      <DetailLayout label={terminal ? "终端详情栏" : undefined}
        mainClassName={terminal ? "detail-main-terminal" : detail ? "" : "detail-main-conversation"}
        panel={terminal ? mailbox : session ? <Properties session={session} source={source} open={open} /> : null}>
        {connection === "offline" && <Notice tone="warning" role="status"><span>暂时无法连接电脑</span>
          <button className="btn small ghost" onClick={reconnect}>重新连接</button></Notice>}
        {error && online && <Notice>{error} <button className="btn small ghost" onClick={update}>重试</button></Notice>}
        <OperationStatus intents={intents} online={online} />
        {terminal ? <LinkedTerminal api={api} session={session} online={online} onError={onError}
          actions={actions} onManaged={setManaged} />
          : detail ? <>{mailbox}<LinkedRecent {...props} open={() => select("conversation")} /></>
          : <LinkedConversation {...props} anchor={target.messageAnchor} />}
        {showComposer && <LinkedComposer source={source} id={id} intents={intents}
          resume={resume ? { start: () => startResume(false), busy: disabled || !!intents.record } : undefined}
          disabled={disabled || !session.live || session.activity?.state === "waiting"} />}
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
      <PageHeader title={sessionDisplayTitle(props.target.title)} icon={<Icon name="chat" />} actions={<DeviceMark {...source} />} />
      <DetailLayout panel={null} mainClassName="detail-main-conversation">
        <Notice tone="warning"><span>暂时无法连接电脑</span><button className="btn small" onClick={reconnect}>重新连接</button></Notice>
        <LinkedConversation key={id} id={id} memory={memory} api={cached} epoch={0} online={false} onError={access.onError} />
      </DetailLayout>
    </div>
  </DetailPanelProvider>;
  return <div className="main fill detail-page">
    <PageHeader title="会话" icon={<Icon name="chat" />} actions={<DeviceMark {...source} />} />
    {status && !status.authorized ? <AccessView inline api={source.api} status={status} reconnect={reconnect} online={online} />
      : connection === "offline" ? <Notice tone="warning"><span>暂时无法连接电脑</span>
        <button className="btn small" onClick={reconnect}>重新连接</button></Notice> : <DetailLoading>正在连接工作区…</DetailLoading>}
  </div>;
}
