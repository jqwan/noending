import { useEffect, useRef, useState } from "react";
import Icon from "../../components/Icon";
import PopupMenu, { PopupMenuItem } from "../../components/PopupMenu";
import type { ProjectFileRoots, TerminalCheck, TerminalSummary } from "../../types";
import type { SessionTaskWork, SessionTaskWorkItem } from "../../mobile/contracts";
import { itemStatus } from "../../taskLabels";
import { directoryForCwd } from "../projects/ProjectFilesPane";
import { useFileGit } from "../git/useFileGit";
import "./chatWork.css";

type Open = (task: SessionTaskWork, item?: SessionTaskWorkItem) => void;

// The same task projection feeds the inspector and the chat. Resolve routes
// in the owning workspace; a peer's id must never be opened on this machine.
function TaskLink({ rows, onOpen }: { rows: SessionTaskWork[]; onOpen: Open }) {
  const ref = useRef<HTMLButtonElement>(null);
  const [open, setOpen] = useState(false);
  const first = rows[0];
  if (!first) return null;
  const item = rows.length === 1 && first.items.length === 1 ? first.items[0] : undefined;
  const label = rows.length > 1 ? rows.length + " 个任务" :
    item ? "事项 · " + item.title : "任务 · " + first.title;
  const go: Open = (task, part) => {
    setOpen(false);
    onOpen(task, part);
  };
  return <>
    <button className="btn small ghost chat-work-task" type="button" ref={ref} aria-expanded={open} aria-haspopup="menu"
      title={item ? first.title + " · " + item.title : label} onClick={() => setOpen(!open)}>
      <Icon name="tasks" /><span className="truncate">{label}</span><Icon name="chevronDown" />
    </button>
    {open && <PopupMenu anchorRef={ref} placement="top" className="chat-task-list" aria-label="打开任务或事项"
      onDismiss={() => setOpen(false)}>
      {rows.map(task => <div role="group" aria-label={task.title} key={task.task_id + task.role}>
        <PopupMenuItem role="menuitem" onClick={() => go(task)}>
          <Icon name="tasks" /><span className="popup-menu-label">{task.title}</span>
          <span className="small muted">{task.role === "lead" ? "负责" : "执行"}</span>
        </PopupMenuItem>
        {task.items.map(part => <PopupMenuItem key={part.id} role="menuitem" className="chat-task-item" onClick={() => go(task, part)}>
          <span className="popup-menu-label">{part.title}</span><span className="small muted">
            {part.activity_status ?? (part.blocked ? "受阻" : itemStatus[part.status as keyof typeof itemStatus] ?? part.status)}
          </span>
        </PopupMenuItem>)}
      </div>)}
    </PopupMenu>}
  </>;
}

function Checks({ items }: { items: TerminalCheck[] }) {
  const ref = useRef<HTMLButtonElement>(null);
  const [open, setOpen] = useState(false);
  const errors = items.filter(item => !item.success).length;
  return <>
    <button type="button" className="btn ghost small chat-checks" ref={ref} onClick={() => setOpen(!open)}
      aria-expanded={open} title="本轮已收到结果的检查命令" data-warning={!!errors || undefined}>
      <Icon name={errors ? "info" : "checkSquare"} />
      {errors ? errors + " 项异常" : items.length + " 项检查"}
    </button>
    {open && <PopupMenu anchorRef={ref} placement="top" role="dialog" className="chat-metric-popup"
      aria-label="本轮检查命令" onDismiss={() => setOpen(false)}>
      <div className="chat-check-title small muted">本轮最近的命令结果</div>
      <dl>{items.map((check, i) => <div key={i} className="chat-check-entry">
        <dt>{check.name}</dt>
        <dd data-warning={!check.success || undefined}>{check.success ? "成功" : "失败"}
          {check.code != null && " · 退出码 " + check.code}</dd>
      </div>)}</dl>
    </PopupMenu>}
  </>;
}

// Resolve the session's actual working directory, independently of whichever
// folder was last being browsed in Files. No arbitrary project fallback.
function Worktree({ projectId, rootId, settled, onOpen }: {
  projectId: string; rootId: string; settled?: number; onOpen: (id: string) => void;
}) {
  const [enabled, setEnabled] = useState(false);
  useEffect(() => {
    // Skip sessions visited in passing while cycling the sidebar.
    const timer = window.setTimeout(() => setEnabled(true), 280);
    return () => window.clearTimeout(timer);
  }, []);
  const { status } = useFileGit(projectId, rootId, enabled, settled);
  if (!status || (!status.changes.length && !status.truncated)) return null;
  const count = status.changes.length + (status.truncated ? "+" : "");
  return <button type="button" className="btn ghost small chat-work-git" onClick={() => onOpen(rootId)}
    title={(status.branch || "分离 HEAD") + " · 当前工作树的全部未提交变更"} aria-label={"查看工作树变更，" + count + " 个文件"}>
    <Icon name="git" /><span className="chat-work-branch truncate">{status.branch}</span>变更 {count}
  </button>;
}

type Props = {
  rows?: SessionTaskWork[] | null;
  open: Open;
  local?: { project: ProjectFileRoots; cwd: string | null; show: (rootId: string) => void };
  terminal?: TerminalSummary;
};

export default function ChatWork({ rows, open, local, terminal }: Props) {
  const rootId = local && directoryForCwd(local.project.workspace_paths, local.cwd)?.rootId;
  const root = rootId && local?.project.workspace_paths.find(item => item.id === rootId);
  const activity = terminal?.activity;
  const checks = activity?.checks;
  const settled = activity && ["completed", "interrupted", "failed"].includes(activity.state)
    ? activity.revision : undefined;
  return <div className="chat-work">
    {rows?.length ? <TaskLink rows={rows} onOpen={open} /> : null}
    {local && root && root.exists && root.git_kind && <Worktree key={root.id} projectId={local.project.project.id}
      rootId={root.id} settled={settled} onOpen={local.show} />}
    {checks?.length ? <Checks items={checks} /> : null}
  </div>;
}
