import { useEffect, useLayoutEffect, useRef, useState } from "react";
import type { Route } from "../../app/routes";
import AgentToolIcon from "../../components/AgentToolIcon";
import { Field, Modal } from "../../components/common";
import { DetailLayout, DetailPanelProvider } from "../../components/DetailLayout";
import { DetailIdentifiers, DetailLoading } from "../../components/DetailSection";
import EmptyState from "../../components/EmptyState";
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

function useSessionFiles(source: LinkedSource, id: string, access: Connection, data: Session | undefined, failed: boolean, reload: () => void) {
  const { online, status } = access;
  const scopeKey = JSON.stringify(["linked-session", source.origin, status?.device_id, id]);
  // Wait for both the session and the directory authenticated for this grant.
  // A stale list row alone cannot establish a session's current project.
  const project = data?.project_id;
  let title = "";
  let retry: (() => void) | undefined;
  if (source.state === "offline" || access.connection === "offline") {
    title = "暂时无法连接电脑";
    retry = () => { access.reconnect(); source.refresh?.(); };
  } else if (!online || source.state === "checking") title = "正在连接工作区…";
  else if (!source.access?.authorized || source.grant !== status?.device_id || source.access.device_id !== source.grant)
    title = "正在核对工作区授权…";
  else if (failed) { title = "暂时无法读取会话项目"; retry = reload; }
  else if (!data) title = "正在读取会话项目…";
  else if (!project) title = "未关联项目";
  else if (source.agents.some(agent => agent.project_id === project)) title = "智能体档案项目不支持文件预览";
  else if (!status?.allow_project_files || !source.access.allow_project_files) title = "未获文件预览权限";
  else if (!source.projects.some(p => p.id === project)) { title = "项目信息暂不可用"; retry = reload; }

  const files = useLinkedFiles(source, title ? undefined : project, scopeKey);
  if (files.fileContext) return files.fileContext;
  title ||= files.error ?? (files.paths ? "暂无可预览目录" : "正在读取工作目录…");
  retry ??= files.retry;
  const hint = title === "未获文件预览权限" ? "请在对方电脑的「设置 → 远程联机 → 设备访问」中检查文件预览权限。" : undefined;
  return { scopeKey, placeholder: <EmptyState title={title} hint={hint}
    actions={retry && <button type="button" className="btn small" onClick={retry}>重试</button>} /> };
}

function SessionContent({ source, id, target, navigate, access }: Props & { access: Connection }) {
  const { bound: api, epoch, online, reconnect, onError, connection, status } = access;
  const { origin, memory } = source;
  const [revision, setRevision] = useState(0);
  const update = () => { setRevision(n => n + 1); source.refresh?.(); };
  const intents = useIntent(api, epoch, online, onError, update);
  const { data, error } = useRead(() => api.session(id), epoch + revision, onError);
  const listed = source.sessions.find(s => s.id === id);
  const session = data ? { ...listed, ...data } : listed;
  const title = sessionDisplayTitle(session?.title ?? target.title);
  const agent = session?.agent as AgentTool | undefined;
  const fileContext = useSessionFiles(source, id, access, data, !!error, update);
  const open = (next: Destination) => navigate({ view: "linked", origin, target: next });
  const select = (entry: Destination["entry"]) => open({ kind: "session", id, title, entry });
  const [initial] = useState(() => memory.pages.get(id) ?? "conversation");
  const preferred = target.messageAnchor ? "conversation" : target.entry ?? initial;
  const detail = preferred === "detail" || preferred === "mailbox";
  const page = detail ? "detail" : "conversation";
  const disabled = !online || !data || !!error || !!session?.archived_at;
  const resume = !!session?.can_resume && !session.live && !session.archived_at;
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
      if (memory.drafts.get(key) === memory.sent.get(key)) memory.drafts.delete(key);
      memory.sent.delete(key);
      showToast(completed.action === "message" ? "消息已提交" : "已保存至信箱");
    }
    intents.dismissNotice();
  }, [completed]);

  const props = { id, api, epoch: epoch + revision, online, onError, memory, agent };
  const mailbox = <LinkedMailbox {...props} source={source} intents={intents} disabled={disabled} open={open} />;
  const showComposer = session && !session.archived_at && !detail && (session.live || resume);
  function startResume() {
    if (resume && !disabled) intents.start(id, "resume");
  }
  return <DetailPanelProvider kind="session" temporaryDrawer fileContext={fileContext}>
    <div className="main fill detail-page">
      <PageHeader title={title} icon={agent ? <AgentToolIcon agent={agent} size={18} /> : <Icon name="chat" />}
        navigation={<div className="session-navigation">
          <SessionPageButtons page={page} onConversation={() => select("conversation")} onDetail={() => select("detail")} />
        </div>}
        actions={<>
          <DeviceMark {...source} />
          <SessionSearchButton sessionId={id} origin={origin} navigate={navigate} />
          <PageActionMenu>
            <PopupMenuItem role="menuitem" onClick={() => select("mailbox")}><Icon name="inbox" />信箱</PopupMenuItem>
            <PopupMenuItem role="menuitem" onClick={reconnect}><Icon name="refresh" />重新检测</PopupMenuItem>
          </PageActionMenu>
        </>} />
      <DetailLayout
        mainClassName={detail ? "" : "detail-main-conversation"}
        panel={session ? <Properties session={session} source={source} open={open} /> : null}>
        {connection === "offline" && <Notice tone="warning" role="status"><span>暂时无法连接电脑</span>
          <button className="btn small ghost" onClick={reconnect}>重新连接</button></Notice>}
        {error && online && <Notice>{error} <button className="btn small ghost" onClick={update}>重试</button></Notice>}
        <OperationStatus intents={intents} online={online} />
        {detail ? <>{mailbox}<LinkedRecent {...props} open={() => select("conversation")} /></>
          : <LinkedConversation {...props} anchor={target.messageAnchor} />}
        {showComposer && <LinkedComposer source={source} id={id} intents={intents}
          resume={resume ? { start: startResume, busy: disabled || !!intents.record } : undefined}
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
