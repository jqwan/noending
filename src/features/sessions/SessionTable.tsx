import { LinkedEntry, type LinkedItem } from "../workspaces/LinkedItems";
import { ellipsisPathMiddle } from "./ellipsisPathMiddle";
import { useViewState } from "../../hooks/useViewState";
import Icon from "../../components/Icon";
import { memo, useMemo, useState } from "react";
import { timeAgo } from "../../components/common";
import AgentToolIcon from "../../components/AgentToolIcon";
import "./sessions.css";
import { type AgentToolStatusEntry, type SessionListItem, type TerminalSummary, type TerminalResumeState } from "../../types";

import {
  openSessionTerminal,
  terminalContinueState,
  desktopContinueState,
  resolveSessionContinueMode,
  useDesktopOpen,
  useToolStatus,
} from "./continueDesktop";
import { api } from "../../api";
import { sessionDetailCache } from "./sessionDetailCache";
import { useSessionContextMenu } from "./SessionRename";
import SessionCurrentItem from "./SessionCurrentItem";
import { useTerminalResumeStates } from "./useTerminalResumeStates";
import { useSessionTerminals } from "./useSessionTerminals";
import type { Route } from "../../app/routes";
import {
  UNTITLED_SESSION,
  NO_CWD,
  PROJECT_PENDING,
  PROJECT_NO_PATH,
  agentDisplayLabel,
  formatDateTime,
  sessionDisplayTitle,
} from "./sessionDisplay";

export {
  UNTITLED_SESSION,
  NO_CWD,
  agentDisplayLabel,
  formatDateTime,
  sessionDisplayTitle,
};

/**
 * Project 单元格。关联来自 `workspace_path_id →
 * WorkspacePath.project_id`；API 的 `session.project_id` 在读取时由该链派生。
 * 缺目录时分别说「待解析」/「无工作目录」。
 */
export interface ProjectCell {
  text: string;
  hint: string;
  /** 弱化显示：值仍然在场，但它不是派生事实。 */
  dim: boolean;
}

export function projectCellFor(
  session: Pick<SessionListItem, "project_id" | "workspace_path_id" | "cwd">,
  projectNameById: Map<string, string>,
): ProjectCell {
  if (session.workspace_path_id) {
    const name = session.project_id ? projectNameById.get(session.project_id) ?? null : null;
    return name
      ? { text: name, hint: `工作目录派生 · ${name}`, dim: false }
      : {
        text: PROJECT_PENDING,
        hint: "项目信息加载中",
        dim: true,
      };
  }
  if (session.project_id) {
    const name = projectNameById.get(session.project_id);
    return {
      text: name ?? "未验证项目",
      hint: "未关联有效工作路径",
      dim: true,
    };
  }
  return (session.cwd ?? "").trim() === ""
    ? {
      text: PROJECT_NO_PATH,
      hint: "无工作目录记录",
      dim: true,
    }
    : {
      text: PROJECT_PENDING,
      hint: "未登记为工作路径",
      dim: true,
    };
}

function cwdDisplayLabel(cwd: string | null | undefined, max: number): string {
  const trimmed = (cwd ?? "").trim();
  if (trimmed === "") return NO_CWD;
  return ellipsisPathMiddle(trimmed, max);
}

/**
 * Sessions 卡片：信息按卡片分组，随窗口宽度自适应，点击进入详情。
 */
export default function SessionCards({
  sessions,
  linked,
  projectNameById,
  viewMode = "cards",
  onOpen,
  onResume,
  onArchive,
  onRestore,
  onDelete,
  busy = false,
  onTerminalResume,
  navigate,
  terminals: externalTerminals, sort, reverse,
}: {
  sessions: SessionListItem[];
  linked?: LinkedItem[];
  sort?: "recent" | "name";
  reverse?: boolean;
  projectNameById: Map<string, string>;
  viewMode?: "cards" | "list";
  onOpen: (sessionId: string) => void;
  onResume: (sessionId: string) => void | Promise<void>;
  onArchive: (sessionId: string) => void;
  onRestore?: (sessionId: string) => void;
  onDelete?: (sessionId: string) => void;
  busy?: boolean;
  onTerminalResume?: (session: SessionListItem) => void;
  navigate?: (r: Route) => void;
  terminals?: TerminalSummary[];
}) {
  const [visibleCount, setVisibleCount] = useViewState("sessions.visibleCount", 100);
  // 「继续」按钮的可用性需要桌面端在场事实：读一次 agent 状态。
  const toolStatus = useToolStatus();
  const { terminals: polledTerminals } = useSessionTerminals(!externalTerminals);
  const terminals = externalTerminals ?? polledTerminals;
  const count = sessions.length + (linked?.length ?? 0);
  const rows = useMemo(() => {
    const combined = [...sessions, ...(linked ?? [])];
    const name = (row: SessionListItem | LinkedItem) => "route" in row ? row.title : sessionDisplayTitle(row.title);
    const date = (row: SessionListItem | LinkedItem) => ("route" in row ? row.date : row.last_activity_at ?? row.started_at) ?? "";
    if (sort || linked?.length) combined.sort((a, b) => sort === "name"
      ? name(a).localeCompare(name(b), "zh-Hans") : date(b).localeCompare(date(a)));
    if (reverse) combined.reverse();
    return combined.slice(0, visibleCount).map(row => "route" in row ? row : {
      session: row, project: projectCellFor(row, projectNameById), date: date(row),
    });
  }, [sessions, linked, visibleCount, projectNameById, sort, reverse]);
  const resumeStates = useTerminalResumeStates(rows.flatMap(row => "session" in row
    && !row.session.archived_at && resolveSessionContinueMode(row.session) === "terminal" ? [row.session.id] : []));

  const terminalsBySessionId = useMemo(() => {
    const map = new Map<string, TerminalSummary[]>();
    for (const t of terminals ?? []) {
      if (!t.session_id) continue;
      const list = map.get(t.session_id);
      if (list) list.push(t);
      else map.set(t.session_id, [t]);
    }
    return map;
  }, [terminals]);

  if (viewMode === "list") {
    return (
      <div className="session-list" key="session-list">
        {rows.map(row => "route" in row
        ? navigate && <LinkedEntry key={row.ref_id} item={row} mode={viewMode} navigate={navigate} />
        : (
          <SessionListRowItem
            key={`list-${row.session.id}`}
            session={row.session}
            project={row.project}
            resumeState={resumeStates[row.session.id]}
            toolStatus={toolStatus}
            onOpen={onOpen}
            onResume={onResume}
            onTerminalResume={onTerminalResume}
            onArchive={onArchive}
            onRestore={onRestore}
            onDelete={onDelete}
            busy={busy}
            navigate={navigate}
            terminals={terminals}
            boundTerminals={terminalsBySessionId.get(row.session.id)}
          />
        ))}
        {count > visibleCount && (
          <div style={{ marginTop: 14, textAlign: "center" }}>
            <button className="btn small ghost" onClick={() => setVisibleCount((count) => count + 100)}>
              显示更多（剩余 {count - visibleCount}）
            </button>
          </div>
        )}
      </div>
    );
  }

  return (
    <div className="ws-grid board-grid" key="session-cards">
      {rows.map(row => "route" in row
        ? navigate && <LinkedEntry key={row.ref_id} item={row} mode={viewMode} navigate={navigate} />
        : (
        <SessionCardItem
          key={`card-${row.session.id}`}
          session={row.session}
          project={row.project}
          resumeState={resumeStates[row.session.id]}
          toolStatus={toolStatus}
          onOpen={onOpen}
          onResume={onResume}
          onTerminalResume={onTerminalResume}
          onArchive={onArchive}
          onRestore={onRestore}
          onDelete={onDelete}
          busy={busy}
          navigate={navigate}
          terminals={terminals}
          boundTerminals={terminalsBySessionId.get(row.session.id)}
        />
      ))}
      {count > visibleCount && (
        <div style={{ gridColumn: "1 / -1", textAlign: "center", marginTop: 8 }}>
          <button className="btn small ghost" onClick={() => setVisibleCount((count) => count + 100)}>
            显示更多（剩余 {count - visibleCount}）
          </button>
        </div>
      )}
    </div>
  );
}

interface SessionRowProps {
  session: SessionListItem;
  project: ProjectCell;
  resumeState?: TerminalResumeState;
  toolStatus: Record<string, AgentToolStatusEntry> | null;
  onOpen: (id: string) => void;
  onResume: (sessionId: string) => void | Promise<void>;
  onTerminalResume?: (session: SessionListItem) => void;
  onArchive: (id: string) => void;
  onRestore?: (id: string) => void;
  onDelete?: (id: string) => void;
  busy?: boolean;
  navigate?: (r: Route) => void;
  terminals?: TerminalSummary[];
  boundTerminals?: TerminalSummary[];
}

const SessionListRowItem = memo(function SessionListRowItem({
  session: s,
  project,
  resumeState,
  toolStatus,
  onOpen,
  onResume,
  onTerminalResume,
  onArchive,
  onRestore,
  onDelete,
  busy,
  navigate,
  terminals,
  boundTerminals,
}: SessionRowProps) {
  const context = useSessionContextMenu(s.id, s.title, s.custom_title);
  return (<>
    <article
      className="session-list-row"
      onContextMenu={context.onContextMenu} onKeyDown={context.onContextKey}
      onPointerEnter={() => {
        if (!sessionDetailCache.has(s.id)) {
          void api.getSessionDetail(s.id).then(d => sessionDetailCache.set(s.id, d)).catch(() => {});
        }
      }}
    >
      <button ref={el => { context.anchor.current = el; }} className="session-open" onClick={() => onOpen(s.id)}>
        <span className="session-list-title" title={sessionDisplayTitle(s.title)}>
          <AgentToolIcon agent={s.agent} size={16} />
          <span>{sessionDisplayTitle(s.title)}</span>
        </span>
        <SessionCurrentItem title={s.current_item_title} />
        <span className="session-list-meta">
          <span>{agentDisplayLabel(s.agent)}</span>
          {!project.dim && (
            <span title={project.hint} className="session-list-tag">
              <Icon name="project" />
              <span>{project.text}</span>
            </span>
          )}
          <span title={formatDateTime(s.last_activity_at ?? s.started_at)}>{timeAgo(s.last_activity_at ?? s.started_at)}</span>
        </span>
        {s.cwd && (
          <span className="session-list-path" title={s.cwd}>
            <Icon name="folder" />
            <span>{cwdDisplayLabel(s.cwd, 90)}</span>
          </span>
        )}
      </button>
      <div className="session-list-actions">
        <SessionResumeButton
          session={s}
          resumeState={resumeState}
          toolStatus={toolStatus}
          onResume={onResume}
          onTerminalResume={onTerminalResume}
          navigate={navigate}
          terminals={terminals}
          boundTerminals={boundTerminals}
        />
        {s.archived_at ? <>
          <button className="btn small ghost icon-button" disabled={busy} title="取消归档" aria-label={`取消归档${sessionDisplayTitle(s.title)}`} onClick={() => onRestore?.(s.id)}><Icon name="unarchive" /></button>
          <button className="btn small ghost icon-button danger" disabled={busy} title="永久删除" aria-label={`永久删除${sessionDisplayTitle(s.title)}`} onClick={() => onDelete?.(s.id)}><Icon name="trash" /></button>
        </> : <button className="btn small ghost icon-button" disabled={busy} title="归档" aria-label={`将${sessionDisplayTitle(s.title)}归档`} onClick={() => onArchive(s.id)}><Icon name="archive" /></button>}
      </div>
    </article>
    {context.menu}
  </>);
});

interface SessionCardProps {
  session: SessionListItem;
  project: ProjectCell;
  resumeState?: TerminalResumeState;
  toolStatus: Record<string, AgentToolStatusEntry> | null;
  onOpen: (id: string) => void;
  onResume: (sessionId: string) => void | Promise<void>;
  onTerminalResume?: (session: SessionListItem) => void;
  onArchive: (id: string) => void;
  onRestore?: (id: string) => void;
  onDelete?: (id: string) => void;
  busy?: boolean;
  navigate?: (r: Route) => void;
  terminals?: TerminalSummary[];
  boundTerminals?: TerminalSummary[];
}

const SessionCardItem = memo(function SessionCardItem({
  session: s,
  project,
  resumeState,
  toolStatus,
  onOpen,
  onResume,
  onTerminalResume,
  onArchive,
  onRestore,
  onDelete,
  busy,
  navigate,
  terminals,
  boundTerminals,
}: SessionCardProps) {
  const context = useSessionContextMenu(s.id, s.title, s.custom_title);
  return (<>
    <article
      className="ws-card session-card full"
      ref={context.anchor} onContextMenu={context.onContextMenu}
      tabIndex={0}
      role="button"
      onClick={() => onOpen(s.id)}
      onPointerEnter={() => {
        if (!sessionDetailCache.has(s.id)) {
          void api.getSessionDetail(s.id).then(d => sessionDetailCache.set(s.id, d)).catch(() => {});
        }
      }}
      onKeyDown={(e) => {
        context.onContextKey(e);
        if (e.target !== e.currentTarget || e.defaultPrevented) return;
        if (e.key === "Enter" || e.key === " ") {
          e.preventDefault();
          onOpen(s.id);
        }
      }}
    >
      <header className="ws-card-head">
        <h3 className="ws-card-title" title={sessionDisplayTitle(s.title)}>
          <AgentToolIcon agent={s.agent} size={16} />
          <span className="truncate">{sessionDisplayTitle(s.title)}</span>
        </h3>
        {s.archived_at && (
          <div className="ws-card-side">
            <span className="badge warn">已归档</span>
          </div>
        )}
      </header>

      <div className="session-card-body">
        <SessionCurrentItem title={s.current_item_title} />
        <div className="board-stats">
          <span title="历史消息">
            <Icon name="chatLines" />
            {s.latest_message_seq ?? 0}<span>消息</span>
            <span className="sr-only">{s.latest_message_seq ?? 0} 条消息</span>
          </span>
        </div>

        {!project.dim && (
          <div className="session-card-prop" title={project.hint}>
            <Icon name="project" />
            <span className="truncate">{project.text}</span>
          </div>
        )}

        {s.cwd && (
          <div className="session-card-path" title={s.cwd}>
            <Icon name="folder" />
            <span className="mono">{cwdDisplayLabel(s.cwd, 40)}</span>
          </div>
        )}
      </div>

      <footer className="ws-card-meta session-card-meta">
        <span className="muted small" title={formatDateTime(s.last_activity_at ?? s.started_at)}>
          {timeAgo(s.last_activity_at ?? s.started_at)}
        </span>
        <div className="ws-card-actions" onClick={(e) => e.stopPropagation()}>
          <SessionResumeButton
            session={s}
            resumeState={resumeState}
            toolStatus={toolStatus}
            onResume={onResume}
            onTerminalResume={onTerminalResume}
            navigate={navigate}
            terminals={terminals}
            boundTerminals={boundTerminals}
          />
          {s.archived_at ? <>
            <button className="btn small ghost icon-button" disabled={busy} title="取消归档" aria-label={`取消归档${sessionDisplayTitle(s.title)}`} onClick={() => onRestore?.(s.id)}><Icon name="unarchive" /></button>
            <button className="btn small ghost icon-button danger" disabled={busy} title="永久删除" aria-label={`永久删除${sessionDisplayTitle(s.title)}`} onClick={() => onDelete?.(s.id)}><Icon name="trash" /></button>
          </> : <button className="btn small ghost icon-button" disabled={busy} title="归档" aria-label={`将${sessionDisplayTitle(s.title)}归档`} onClick={() => onArchive(s.id)}><Icon name="archive" /></button>}
        </div>
      </footer>
    </article>
    {context.menu}
  </>);
});

/** Single inline continue action: terminal-capable formats use terminal, otherwise desktop. */
export function SessionResumeButton({
  session,
  toolStatus,
  onResume,
  onTerminalResume,
  navigate,
  terminals,
  boundTerminals: passedBoundTerminals,
  resumeState,
}: {
  session: SessionListItem;
  toolStatus: Record<string, AgentToolStatusEntry> | null;
  onResume: (sessionId: string) => void | Promise<void>;
  onTerminalResume?: (session: SessionListItem) => void;
  navigate?: (r: Route) => void;
  terminals?: TerminalSummary[];
  boundTerminals?: TerminalSummary[];
  resumeState?: TerminalResumeState;
}) {
  const [terminalBusy, setTerminalBusy] = useState(false);
  const desktop = useDesktopOpen(session.agent);
  const mode = resolveSessionContinueMode(session);

  const boundTerminals = useMemo(() => {
    if (passedBoundTerminals) return passedBoundTerminals;
    return (terminals ?? []).filter((t) => t.session_id === session.id);
  }, [passedBoundTerminals, terminals, session.id]);

  if (mode === "terminal") {
    const terminalCount = boundTerminals.length;
    const runningCount = boundTerminals.filter(t => t.live).length;
    const hasLiveTerminal = runningCount > 0;
    const connecting = terminalBusy && !hasLiveTerminal;
    const availability = terminalContinueState(session.id, boundTerminals, resumeState, !!session.archived_at);

    const handleTerminal = async (e: React.MouseEvent) => {
      e.stopPropagation();
      if (terminalBusy || availability.disabled) return;
      if (onTerminalResume) {
        onTerminalResume(session);
        return;
      }
      if (!navigate) return;
      setTerminalBusy(true);
      try {
        await openSessionTerminal(session, navigate);
      } finally {
        setTerminalBusy(false);
      }
    };

    const terminalTitle = connecting ? "正在连接终端" : availability.disabled ? availability.title : hasLiveTerminal
      ? `切回终端（${runningCount} 个已连接终端）` : availability.title;

    return (
      <button
        className={`btn small ghost icon-button${connecting ? " terminal-connecting" : hasLiveTerminal ? " terminal-running" : (terminalCount > 0 ? " terminal-exited" : "")}`}
        title={terminalTitle}
        aria-label={`在终端中继续${sessionDisplayTitle(session.title)}`}
        aria-busy={connecting} disabled={availability.disabled || terminalBusy || (!onTerminalResume && !navigate)}
        onClick={handleTerminal}
      >
        <Icon name={connecting ? "refresh" : "terminal"} />
      </button>
    );
  }

  const { disabled, title } = desktopContinueState(session, toolStatus?.[session.agent] ?? null);
  return (
    <button
      className="btn small ghost icon-button"
      title={desktop.busy ? "正在打开桌面应用…" : title}
      aria-label={`在桌面应用中继续${sessionDisplayTitle(session.title)}`}
      aria-busy={desktop.busy}
      disabled={disabled || desktop.busy}
      onClick={(e) => {
        e.stopPropagation();
        void desktop.open(session.id, onResume);
      }}
    >
      <Icon name="desktop" />
    </button>
  );
}
