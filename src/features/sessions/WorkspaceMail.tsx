import MailId from "../../components/MailId";
import { createContext, useCallback, useContext, useEffect, useRef, useState, type ReactNode } from "react";
import { api } from "../../api";
import { AGENT_TOOL_LABELS, type WorkspaceContact, type WorkspaceMailbox, type WorkspaceQueued, type WorkspaceReceipt } from "../../types";
import { Modal } from "../../components/common";
import { DetailList, DetailListRow } from "../../components/DetailSection";
import Icon from "../../components/Icon";
import Notice from "../../components/Notice";
import { formatDateTime, sessionDisplayTitle } from "./sessionDisplay";

interface MailRoutes {
  session: string | null;
  data: WorkspaceMailbox | null;
  error: string;
  refresh: () => Promise<void>;
  queued: (item: WorkspaceQueued, contact: WorkspaceContact) => void;
}
const Context = createContext<MailRoutes | null>(null);

// A peer address is scoped to the local return session, never a global contact.
export function WorkspaceMailProvider({ session, latest, children }: {
  session: string | null; latest?: string; children: ReactNode;
}) {
  const [result, setResult] = useState<{ session: string; data: WorkspaceMailbox | null; error: string }>();
  const version = useRef(0);
  const refresh = useCallback(async () => {
    if (!session) return;
    const request = ++version.current;
    try {
      const data = await api.workspaceMailbox(session);
      if (request === version.current) setResult({ session, data, error: "" });
    } catch (error) {
      if (request === version.current) setResult(current => ({
        session, data: current?.session === session ? current.data : null, error: String(error),
      }));
    }
  }, [session]);
  useEffect(() => {
    void refresh();
    return () => { version.current++; };
  }, [refresh, latest]);

  const data = result?.session === session ? result.data : null;
  const error = result?.session === session ? result.error : "";
  function queued(item: WorkspaceQueued, contact: WorkspaceContact) {
    if (!session || !data) return;
    version.current++;
    const receipt: WorkspaceReceipt = {
      message_id: item.message_id, address: item.session, created_at: item.created_at, status: item.status,
      title: contact.title, workspace: contact.workspace,
    };
    setResult(current => {
      if (current?.session !== session || !current.data || current.data.sent.some(r => r.message_id === item.message_id)) return current;
      return { ...current, data: { ...current.data, sent: [receipt, ...current.data.sent] } };
    });
  }
  return <Context.Provider value={{ session, data, error, refresh, queued }}>{children}</Context.Provider>;
}

export function useWorkspaceMail(watch = false) {
  const value = useContext(Context);
  const refresh = value?.refresh;
  useEffect(() => {
    if (!watch || !refresh) return;
    const visible = () => { if (!document.hidden) void refresh(); };
    visible();
    const timer = window.setInterval(visible, 4000);
    document.addEventListener("visibilitychange", visible);
    return () => {
      window.clearInterval(timer);
      document.removeEventListener("visibilitychange", visible);
    };
  }, [watch, refresh]);
  return value;
}

const sessionStates = {
  busy: "工作中", waiting: "等待输入", running: "运行中", idle: "空闲",
  not_running: "未运行", external: "外部会话", unknown: "状态未知",
};

export function contactLabel(contact: WorkspaceContact) {
  if (contact.personal && contact.agent_name) {
    const { workspace, agent_name, id, tool, state, work } = contact;
    return [workspace, agent_name, id.slice(0, 8), tool && AGENT_TOOL_LABELS[tool],
      state && sessionStates[state], work?.lead_count && `负责 ${work.lead_count} 项任务`,
      work?.item_count && `执行 ${work.item_count} 个事项`].filter(Boolean).join(" · ");
  }
  return [contact.workspace, sessionDisplayTitle(contact.title), contact.project].filter(Boolean).join(" · ");
}

export function recipientOptions(contacts: WorkspaceContact[]) {
  const labels = contacts.map(contactLabel);
  const counts = new Map<string, number>();
  for (const name of labels) counts.set(name, (counts.get(name) ?? 0) + 1);
  return [{ value: "", label: "本机 · 本次对话" }, ...contacts.map(({ address }, i) => {
    // Keep a distinguishing prefix visible even if a long title is truncated.
    const ids = address.split(":").slice(1).map(id => id.slice(0, 8)).join("/");
    const prefix = counts.get(labels[i]) === 1 ? "远程" : `远程 ${ids}`;
    return { value: address, label: `${prefix} · ${labels[i]}` };
  })];
}

const statuses = { queued: "待投递", delivered: "已送达", read: "已读", rejected: "已拒收" };

export function WorkspaceReceipts() {
  const [open, setOpen] = useState(false);
  const mail = useWorkspaceMail(open);
  const sent = mail?.data?.sent ?? [];
  if (!mail || (!open && !sent.length && !mail.data?.contacts.length)) return null;
  return <>
    <button type="button" className="btn small ghost" onClick={() => setOpen(true)}>投递记录</button>
    {open && <Modal title="远程投递记录" onClose={() => setOpen(false)} wide
      actions={<button className="btn small ghost icon-button" aria-label="刷新投递记录" title="刷新投递记录"
        onClick={() => void mail.refresh()}><Icon name="refresh" /></button>}>
      <p className="small muted">已送达表示信件已存入对方信箱。对方会话标记已读后，回执才会更新为已读。</p>
      {mail.error && <Notice>{mail.error}</Notice>}
      {sent.length ? <DetailList label="远程发信记录" compact>
        {sent.map(item => <DetailListRow key={item.message_id} icon={<Icon name="inbox" />}
          title={<bdi>{item.workspace} · {sessionDisplayTitle(item.title)}</bdi>}
          titleHint={`${item.workspace} · ${sessionDisplayTitle(item.title)}\n${item.address}\n${item.message_id}`}
          description={<>{formatDateTime(item.created_at)} · <MailId id={item.message_id} label="投递信件 ID"/></>}
          meta={<span className={`badge${item.status === "rejected" ? " warn" : item.status === "read" ? " success" : ""}`}>{statuses[item.status]}</span>} />)}
      </DetailList> : <p className="small muted">暂无可显示的投递记录。</p>}
    </Modal>}
  </>;
}
