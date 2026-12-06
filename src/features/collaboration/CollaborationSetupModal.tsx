import { useEffect, useRef, useState } from "react";
import { api } from "../../api";
import AgentToolIcon from "../../components/AgentToolIcon";
import CustomSelect from "../../components/CustomSelect";
import { DetailLoading } from "../../components/DetailSection";
import DialogActions from "../../components/DialogActions";
import Icon from "../../components/Icon";
import { Modal } from "../../components/common";
import type { Route } from "../../app/routes";
import { useResourceRead } from "../../hooks/useResourceRead";
import { teamAgentsResource } from "../teams/teamResources";
import type { CollaborationCandidate, CollaborationCandidatePage, CollaborationStartedMember, Team, TeamAgent, WorkstreamProject } from "../../types";
import CollaborationCoordinator from "./CollaborationCoordinator";
import { WAKE_LABEL, defaultWakeMethod } from "./collaborationState";

const PAGE = 20;

type DraftMember = CollaborationStartedMember & Pick<CollaborationCandidate, "title" | "project_id" | "agent_id">;
export interface CollaborationSelection {
  selected: DraftMember[];
  coordinator: string | null;
}

function sessionName(session: Pick<CollaborationCandidate, "title" | "session_id">) {
  return session.title || `会话 ${session.session_id.slice(0, 8)}`;
}

export default function CollaborationSetupModal({
  taskId, projects, agents, teams, teamsError, retryTeams, selection, firstMessage, navigate, onChange, onClose, onStart,
}: {
  taskId: string;
  projects: WorkstreamProject[];
  agents: TeamAgent[];
  teams: Team[];
  teamsError: string;
  retryTeams: () => void;
  selection: CollaborationSelection;
  firstMessage: string | null;
  navigate: (route: Route) => void;
  onChange: (next: CollaborationSelection) => void;
  onClose: () => void;
  onStart: () => void;
}) {
  const [query, setQuery] = useState("");
  const [sourceFilter, setSourceFilter] = useState("");
  const { value: teamAgents } = useResourceRead(teamAgentsResource, "agents", teams.length > 0);
  const projectId = projects.find(project => `project:${project.id}` === sourceFilter)?.id ?? null;
  const agentId = agents.find(agent => `agent:${agent.id}` === sourceFilter)?.id ?? null;
  const team = teams.find(team => `team:${team.id}` === sourceFilter);
  const teamId = team?.id ?? null;
  const filter = query.trim();
  const scope = JSON.stringify([taskId, projectId, agentId, teamId, filter, team?.revision,
    projects.map(project => project.id).sort(), agents.map(agent => agent.id).sort()]);
  const [result, setResult] = useState<{ scope: string; page: CollaborationCandidatePage } | null>(null);
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const [retry, setRetry] = useState(0);
  const request = useRef(0);
  const page = result?.scope === scope ? result.page : null;
  const hasSources = projects.length + agents.length > 0;
  const projectNames = new Map(projects.map(project => [project.id, project.name]));
  const agentNames = new Map([...(teamAgents ?? []), ...agents].map(agent => [agent.id, agent.name]));

  useEffect(() => {
    const current = ++request.current;
    setError("");
    setBusy(hasSources);
    if (!hasSources) return;
    const timer = window.setTimeout(() => {
      api.collaborationCandidates(taskId, null, PAGE, projectId, filter || null, agentId, teamId).then(next => {
        if (request.current === current) setResult({ scope, page: next });
      }).catch(error => {
        if (request.current === current) setError(String(error));
      }).finally(() => {
        if (request.current === current) setBusy(false);
      });
    }, filter ? 180 : 0);
    return () => { window.clearTimeout(timer); request.current += 1; };
  }, [taskId, projectId, agentId, teamId, filter, scope, retry, hasSources]);

  const loadMore = async () => {
    if (!page?.next_cursor || busy) return;
    const current = ++request.current;
    setBusy(true);
    setError("");
    try {
      const next = await api.collaborationCandidates(taskId, page.next_cursor, PAGE, projectId, filter || null, agentId, teamId);
      if (request.current !== current) return;
      const existing = new Set(page.items.map(item => item.session_id));
      setResult({ scope, page: { ...next, items: [...page.items, ...next.items.filter(item => !existing.has(item.session_id))] } });
    } catch (error) {
      if (request.current === current) setError(String(error));
    } finally {
      if (request.current === current) setBusy(false);
    }
  };

  const { selected, coordinator } = selection;
  const remove = (sessionId: string) => onChange({
    selected: selected.filter(member => member.session_id !== sessionId),
    coordinator: coordinator === sessionId ? null : coordinator,
  });
  const add = (candidate: CollaborationCandidate) => {
    const wake = defaultWakeMethod(candidate.wake_modes);
    if (!wake || candidate.unavailable_reason) return;
    const { session_id, title, project_id, agent_id } = candidate;
    onChange({ selected: [...selected, { session_id, title, project_id, agent_id, wake_method: wake }], coordinator });
  };

  return (
    <Modal title="选择协作成员" wide onClose={onClose}>
      <div className="collab-setup-columns">
        <section className="collab-setup-pane" aria-labelledby="collab-available-heading">
          <h3 id="collab-available-heading">候选会话</h3>
          {hasSources && <div className="collab-setup-filters">
            <input type="search" aria-label="搜索候选会话" placeholder="搜索标题或运行工具…" value={query}
              onChange={event => setQuery(event.target.value)} />
            {projects.length + agents.length + teams.length > 1 && <CustomSelect ariaLabel="筛选候选来源"
              value={projectId || agentId || teamId ? sourceFilter : ""}
              options={[
                { value: "", label: "全部来源" },
                ...projects.map(project => ({ value: `project:${project.id}`, label: project.name, icon: "project" as const })),
                ...agents.map(agent => ({ value: `agent:${agent.id}`, label: agent.name, icon: "spark" as const })),
                ...teams.map(team => ({ value: `team:${team.id}`, label: `团队 · ${team.name}`, icon: "team" as const })),
              ]}
              onChange={setSourceFilter} />}
          </div>}
          {teamsError && <div className="row">
            <p className="warning small" role="alert">读取关联团队失败。{teamsError}</p>
            <button type="button" className="btn small" onClick={retryTeams}>重试读取团队</button>
          </div>}
          {!hasSources ? <p className="muted small">请先为任务关联项目或智能体。</p>
            : !page && !error ? <DetailLoading>正在读取候选会话…</DetailLoading> : null}
          {page && !page.items.length && !error && !busy && <p className="muted small">
            {filter ? "没有匹配的会话。" : "所选来源没有会话。"}
          </p>}
          {page && page.items.length > 0 && <ul className="collab-candidate-list collab-setup-scroll" aria-label="候选会话列表" tabIndex={0}>
            {page.items.map(candidate => {
              const name = sessionName(candidate);
              const agentName = candidate.agent_id ? agentNames.get(candidate.agent_id) : undefined;
              const projectName = candidate.project_id ? projectNames.get(candidate.project_id) : undefined;
              const source = agentName ? `智能体 · ${agentName}` : projectName ?? team?.name;
              const chosen = selected.find(member => member.session_id === candidate.session_id);
              const blocked = candidate.unavailable_reason ?? (candidate.wake_modes.length === 0 ? "这段对话暂时无法继续" : null);
              return (
                <li className="collab-candidate" key={candidate.session_id}>
                  <input type="checkbox" aria-label={name} checked={!!chosen} disabled={!!blocked && !chosen}
                    onChange={event => event.target.checked ? add(candidate) : remove(candidate.session_id)} />
                  {candidate.agent && <AgentToolIcon agent={candidate.agent} />}
                  <div className="collab-candidate-copy">
                    <button type="button" className="link truncate" title={name}
                      onClick={() => {
                        onClose();
                        navigate({ view: "session", sessionId: candidate.session_id, initialTitle: name, initialTool: candidate.agent ?? undefined });
                      }}>{name}</button>
                    {source && <div className="small muted truncate" title={source}>{source}</div>}
                    {blocked && <div className="small muted">{blocked}</div>}
                  </div>
                  {chosen && candidate.wake_modes.length > 1 && <div className="collab-candidate-wake" role="group" aria-label={`${name} 的继续方式`}>
                    {candidate.wake_modes.map(mode => (
                      <button key={mode} type="button" className="btn ghost icon-button small" aria-label={WAKE_LABEL[mode]}
                        title={WAKE_LABEL[mode]} aria-pressed={chosen.wake_method === mode}
                        onClick={() => onChange({ selected: selected.map(member => member === chosen ? { ...member, wake_method: mode } : member), coordinator })}>
                        <Icon name={mode} />
                      </button>
                    ))}
                  </div>}
                </li>
              );
            })}
          </ul>}
          {error && <p role="alert" className="warning small">{error}</p>}
          {page?.next_cursor ? <button type="button" className="btn small ghost" disabled={busy} onClick={() => void loadMore()}>
            {busy ? "加载中…" : error ? "重试加载更多" : "加载更多候选"}
          </button> : error && <button type="button" className="btn small" onClick={() => setRetry(value => value + 1)}>重试读取</button>}
        </section>
        <section className="collab-setup-pane" aria-labelledby="collab-selected-heading">
          <h3 id="collab-selected-heading">已选成员（{selected.length}）</h3>
          {selected.length ? <ul className="collab-candidate-list collab-setup-scroll" aria-label="已选成员列表" tabIndex={0}>
            {selected.map(member => (
              <li key={member.session_id} className="collab-setup-selected">
                <div className="collab-candidate-copy">
                  <span className="truncate" title={sessionName(member)}>{sessionName(member)}</span>
                  <span className="small muted">{WAKE_LABEL[member.wake_method]}</span>
                </div>
                <button type="button" className="btn ghost icon-button small" aria-label={`移除${sessionName(member)}`}
                  title="移除成员" onClick={() => remove(member.session_id)}><Icon name="close" /></button>
              </li>
            ))}
          </ul> : <p className="muted small">至少选择 2 个会话。</p>}
          <CollaborationCoordinator value={coordinator} disabled={false} members={selected.map(member => ({ id: member.session_id, title: sessionName(member) }))}
            onChange={sessionId => onChange({ selected, coordinator: sessionId })} />
        </section>
      </div>
      {firstMessage && <details className="collab-setup-message" open>
        <summary>随协作发送的首条消息</summary>
        <p className="small">{firstMessage}</p>
      </details>}
      <DialogActions>
        {selected.length === 1 && <span className="small muted collab-setup-hint" role="status">还需选择 1 个会话。</span>}
        <button type="button" className="btn" onClick={onClose}>取消</button>
        <button type="button" className="btn primary" disabled={selected.length < 2} onClick={onStart}>
          {firstMessage ? "发送并开启" : "开启协作"}
        </button>
      </DialogActions>
    </Modal>
  );
}
