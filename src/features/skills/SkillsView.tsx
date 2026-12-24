import { useBoard, byName } from "../../hooks/useBoard";
import BoardLoading from "../../components/BoardLoading";
import BoardToolbar, { boardCount } from "../../components/BoardToolbar";
import EmptyState from "../../components/EmptyState";
import Notice from "../../components/Notice";
import { useCallback, useEffect, useRef, useState } from "react";
import { api } from "../../api";
import type { Route } from "../../app/routes";
import Icon from "../../components/Icon";
import PageHeader from "../../layout/PageHeader";
import { useViewScroll, useViewState } from "../../hooks/useViewState";
import { AGENT_TOOL_LABELS } from "../../types";
import { SKILL_AGENTS } from "./skillAgents";
import type { SkillInventory, SkillLocation, SkillResource, Project, WorkspacePath } from "../../types";
import { locationSupportsAgent, displayScanWarning, skillDetailRoute, resourceLocations, under } from "./skillPresentation";
import SkillSourceDialog from "./SkillSourceDialog";
import SkillConfigDialog from "./SkillConfigDialog";
import SkillRegisterDialog from "./SkillRegisterDialog";
import { skillDetailCache, skillCatalogCache, setSkillCatalogCache, skillProjectsCache, setSkillProjectsCache } from "./skillDetailCache";
import "./skills.css";
import { projectDetailCache } from "../projects/projectDetailCache";

type RegistrationFilter = "registered" | "unregistered";

const EMPTY: SkillInventory = { resources: [], locations: [], warnings: [] };

export default function SkillsView({ initialProjectId = "", navigate }: {
  initialProjectId?: string; navigate: (route: Route) => void;
}) {
  const stateKey = `skills.${initialProjectId}`;
  const [registration, setRegistration] = useViewState<RegistrationFilter>(`${stateKey}.registration`, "registered");
  const [projects, setProjects] = useState<Project[]>(() => skillProjectsCache ?? []);
  const board = useBoard(stateKey, [byName, { value: "scope", label: "启用范围" }], registration,
    initialProjectId ? { scope: [initialProjectId] } : {});
  const { query, viewMode, sort, match } = board;
  const scopes = board.filters.scope;
  const [paths, setPaths] = useState<WorkspacePath[]>([]);
  const [inventory, setInventory] = useState<SkillInventory>(() => skillCatalogCache ?? EMPTY);
  const [loading, setLoading] = useState(() => !skillCatalogCache);
  const [error, setError] = useState("");
  const [adding, setAdding] = useState(false);
  const [configuring, setConfiguring] = useState<SkillResource | null>(null);
  const [registeringSkill, setRegisteringSkill] = useState<SkillResource | null>(null);
  const request = useRef(0);
  const enabledLocations = (locations: SkillLocation[]) => locations.filter(l => {
    if (scopes && l.scope !== "user" && !paths.some(p => under(l.path, p.canonical_path))) return false;
    return !board.filters.tool || SKILL_AGENTS.some(agent => match("tool", agent) && locationSupportsAgent(l, agent));
  });

  useEffect(() => { let live = true; void api.listProjects().then(rows => { if (live) { setSkillProjectsCache(rows); setProjects(rows); } }).catch(e => { if (live) setError(String(e)); }); return () => { live = false; }; }, []);
  useEffect(() => {
    let live = true;
    const ids = scopes?.filter(id => id !== "user") ?? [];
    setPaths(ids.flatMap(id => projectDetailCache.get(id)?.workspace_paths ?? []));
    if (ids.length) void Promise.all(ids.map(id => api.getProjectDetail(id))).then(details => {
      if (live) setPaths(details.flatMap(d => d.workspace_paths));
    }).catch(e => { if (live) setError(String(e)); });
    return () => { live = false; };
  }, [scopes]);

  const refresh = useCallback(async (silent = false) => {
    const seq = ++request.current;
    if (!silent && !skillCatalogCache) setLoading(true);
    setError("");
    try {
      const value = await api.listSkillCatalog();
      if (seq === request.current) {
        setSkillCatalogCache(value);
        setInventory(value);
      }
    } catch (e) {
      if (seq === request.current) {
        setError(String(e));
        if (!skillCatalogCache) setInventory(EMPTY);
      }
    } finally {
      if (seq === request.current && !silent) setLoading(false);
    }
  }, []);
  useEffect(() => {
    setAdding(false);
    setConfiguring(null);
    setRegisteringSkill(null);
    void refresh(!!skillCatalogCache);
    return () => { ++request.current; };
  }, [refresh]);

  const categoryRows = inventory.resources.filter(row => row.registered === (registration === "registered"));
  const rows = categoryRows.filter(row => {
    const locations = resourceLocations(inventory, row);
    const enabled = enabledLocations(locations).length > 0;
    if ((scopes || board.filters.tool) && !enabled && !board.filters.state) return false;
    if (!match("state", row.error ? "error" : enabled ? "enabled" : "disabled")) return false;
    const term = query.trim().toLowerCase();
    return [row.id, row.name, row.description, row.path].some(field => field.toLowerCase().includes(term));
  });
  const scopeRank = (row: SkillResource) => {
    const locations = resourceLocations(inventory, row);
    if (locations.some(location => location.scope === "user")) return 0;
    return locations.some(location => location.scope === "project") ? 1 : 2;
  };
  const visibleRows = [...rows].sort(sort === "scope"
    ? (a, b) => scopeRank(a) - scopeRank(b) || a.name.localeCompare(b.name, "zh-Hans")
    : (a, b) => a.name.localeCompare(b.name, "zh-Hans"));
  if (board.reverse) visibleRows.reverse();
  const scrollRef = useViewScroll(`${stateKey}.scroll`, !loading);

  return <div className="main board-page skills-page">
    <PageHeader title="技能" count={boardCount(loading ? undefined : visibleRows.length, categoryRows.length, board.active)} icon={<Icon name="skill" />} navigation={<div className="settings-seg icon-seg" role="group" aria-label="技能托管状态">
        <button className={registration === "registered" ? "on" : ""} aria-pressed={registration === "registered"} aria-label="已托管" title="已托管" onClick={() => setRegistration("registered")}><Icon name="skill" /></button>
        <button className={registration === "unregistered" ? "on" : ""} aria-pressed={registration === "unregistered"} aria-label="未托管" title="未托管" onClick={() => setRegistration("unregistered")}><Icon name="archive" /></button>
      </div>}
        actions={<>
      <button className="btn ghost icon-button" aria-label="托管 Skill 源" title="托管 Skill 源" disabled={loading} onClick={() => setAdding(true)}><Icon name="plus" /></button>
    </>} />
    <div className="board-scroll" ref={scrollRef}>
      <BoardToolbar board={board} searchLabel="搜索技能" placeholder="搜索名称、说明、路径或 ID" groups={[
        { key: "tool", label: "运行工具", options: SKILL_AGENTS.map(value => ({ value, label: AGENT_TOOL_LABELS[value] })) },
        { key: "scope", label: "启用范围", options: [{ value: "user", label: "用户级技能" },
          ...projects.map(p => ({ value: p.id, label: p.name + (p.visibility === "archived" ? "（已归档）" : "") }))] },
        { key: "state", label: "启用状态", options: [
          { value: "enabled", label: "已启用" }, { value: "disabled", label: "未启用" }, { value: "error", label: "配置异常" },
        ] },
      ]}/>
      {error && <Notice role="alert" >{error}</Notice>}
      <BoardLoading loading={loading && !error} viewMode={viewMode} />
      {inventory.warnings.length > 0 && <details className="skill-warnings"><summary>部分来源无法读取（{inventory.warnings.length}）</summary>{inventory.warnings.map((warning, i) => <p key={i}>{displayScanWarning(warning)}</p>)}</details>}
      <section className={viewMode === "cards" ? "ws-grid board-grid skill-cards" : "skill-list"} aria-label="技能">
        {!loading && !error && !visibleRows.length && <EmptyState title="没有匹配的技能。" />}
        {visibleRows.map(row => {
          const locations = resourceLocations(inventory, row);
          const enabled = enabledLocations(locations).length > 0;
          const canConfigure = row.registered;
          const status = row.error ? <span className="badge warn">配置异常</span>
            : !enabled && <span className="badge">未启用</span>;
          const source = <>
            {row.registered ? "已托管" : "本地发现"}
            {row.error && !enabled && <> · <span>未启用</span></>}
          </>;

          if (viewMode === "cards") {
            return (
              <article
                key={`card-${row.id}`}
                className="ws-card full skill-card"
                tabIndex={0}
                role="button"
                onClick={() => navigate(skillDetailRoute(row))}
                onPointerEnter={() => {
                  if (!skillDetailCache.has(row.id)) {
                    api.getSkillDetail(row.id).then(bundle => {
                      if (bundle) skillDetailCache.set(row.id, bundle);
                    }).catch(() => {});
                  }
                }}
                onKeyDown={e => {
                  if (e.target !== e.currentTarget) return;
                  if (e.key === "Enter" || e.key === " ") {
                    e.preventDefault();
                    navigate(skillDetailRoute(row));
                  }
                }}
              >
                <header className="ws-card-head">
                  <h3 className="ws-card-title" title={row.name}>
                    <Icon name="skill" />
                    <span className="truncate">{row.name}</span>
                  </h3>
                  {status && <div className="ws-card-side">{status}</div>}
                </header>

                <div className="ws-card-body">
                  {row.description && (
                    <p className="ws-card-desc skill-description" title={row.description}>
                      {row.description}
                    </p>
                  )}
                </div>

                <footer className="ws-card-meta">
                  <span className="muted small">{source}</span>
                  <div className="ws-card-actions" onClick={e => e.stopPropagation()}>
                    {canConfigure ? (
                      <button
                        type="button"
                        className="btn small ghost icon-button"
                        aria-label="配置"
                        title="配置"
                        onClick={e => {
                          e.stopPropagation();
                          setConfiguring(row);
                        }}
                      >
                        <Icon name="sliders" />
                      </button>
                    ) : (
                      <button
                        type="button"
                        className="btn small ghost icon-button"
                        aria-label="托管"
                        title="托管到 NoEnding 后才能在用户级和项目中配置"
                        onClick={e => {
                          e.stopPropagation();
                          setRegisteringSkill(row);
                        }}
                      >
                        <Icon name="adopt" />
                      </button>
                    )}
                  </div>
                </footer>
              </article>
            );
          }

          return (
            <article
              key={`list-${row.id}`}
              className="skill-list-row"
            >
              <button
                type="button"
                className="skill-open"
                onClick={() => navigate(skillDetailRoute(row))}
                onPointerEnter={() => {
                  if (!skillDetailCache.has(row.id)) {
                    api.getSkillDetail(row.id).then(bundle => {
                      if (bundle) skillDetailCache.set(row.id, bundle);
                    }).catch(() => {});
                  }
                }}
              >
                <div className="skill-list-title" title={row.name}>
                  <Icon name="skill" />
                  <span>{row.name}</span>
                  {status}
                </div>
                <div className="skill-list-meta">
                  <span>{source}</span>
                  {row.description && (
                    <span className="skill-list-desc" title={row.description}>{row.description}</span>
                  )}
                </div>
              </button>
              <div className="skill-list-actions" onClick={e => e.stopPropagation()}>
                {canConfigure ? (
                  <button
                    type="button"
                    className="btn small ghost icon-button"
                    aria-label="配置"
                    title="配置"
                    onClick={e => {
                      e.stopPropagation();
                      setConfiguring(row);
                    }}
                  >
                    <Icon name="sliders" />
                  </button>
                ) : (
                  <button
                    type="button"
                    className="btn small ghost icon-button"
                    aria-label="托管"
                    title="托管到 NoEnding 后才能在用户级和项目中配置"
                    onClick={e => {
                      e.stopPropagation();
                      setRegisteringSkill(row);
                    }}
                  >
                    <Icon name="adopt" />
                  </button>
                )}
              </div>
            </article>
          );
        })}
      </section>
    </div>
    {adding && <SkillSourceDialog onClose={() => setAdding(false)} onDone={() => { setAdding(false); void refresh(); }} />}
    {configuring && <SkillConfigDialog resource={configuring} locations={inventory.locations}
      onClose={() => setConfiguring(null)} onDone={async () => { await refresh(true); setConfiguring(null); }} />}
    {registeringSkill && <SkillRegisterDialog id={registeringSkill.id} name={registeringSkill.name}
      onClose={() => setRegisteringSkill(null)} onDone={() => { skillDetailCache.delete(registeringSkill.id); setRegisteringSkill(null); void refresh(true); }} />}
  </div>;
}
