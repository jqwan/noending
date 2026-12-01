import { useState } from "react";
import { api } from "../../api";
import type { Route, TeamRolesTab } from "../../app/routes";
import BoardLoading from "../../components/BoardLoading";
import CustomSelect from "../../components/CustomSelect";
import BoardToolbar from "../../components/BoardToolbar";
import EmptyState from "../../components/EmptyState";
import Icon, { type IconName } from "../../components/Icon";
import { useViewPreference, useViewScroll, useViewState } from "../../hooks/useViewState";
import PageHeader from "../../layout/PageHeader";
import { FileWarnings } from "../agents/AgentRoles";
import { ReadFailure, TeamActionDialog, TeamForm, TemplateForm } from "./TeamForms";
import { rememberRoleTemplate, rememberTeam, roleTemplateCatalogResource, teamCatalogResource } from "./teamResources";
import { useTeamRead } from "./useTeamRead";

type BoardEntry = { id: string; name: string; description: string; meta?: string; category: string; search: string[]; route: Route };
type BoardMode = "cards" | "list";

const boardFilters = {
  teams: {
    label: "职位配备",
    options: [
      { value: "all", label: "全部" }, { value: "vacant", label: "有空缺职位" },
      { value: "filled", label: "职位均已配备" }, { value: "empty", label: "尚未设立职位" },
    ],
  },
  templates: {
    label: "提示词",
    options: [
      { value: "all", label: "全部" }, { value: "written", label: "已填写" }, { value: "blank", label: "未填写" },
    ],
  },
};

export default function TeamsRolesView({ tab = "teams", navigate }: {
  tab?: TeamRolesTab; navigate: (route: Route) => void;
}) {
  const [creating, setCreating] = useState(false);
  const teams = tab === "teams";
  const action = teams ? "新建团队" : "新建职位模板";
  return <div className="main board-page">
    <PageHeader title="团队与角色" icon={<Icon name="team" />} navigation={
      <div className="settings-seg icon-seg" role="group" aria-label="团队与角色子页">
        <button type="button" className={teams ? "on" : ""} aria-pressed={teams} aria-label="团队" title="团队"
          onClick={() => navigate({ view: "team-roles" })}><Icon name="team" /></button>
        <button type="button" className={!teams ? "on" : ""} aria-pressed={!teams} aria-label="职位模板" title="职位模板"
          onClick={() => navigate({ view: "team-roles", tab: "templates" })}><Icon name="file" /></button>
      </div>
    } actions={<button type="button" className="btn ghost icon-button" aria-label={action} title={action}
      onClick={() => setCreating(true)}><Icon name="plus" /></button>} />
    {teams ? <TeamsBoard navigate={navigate} /> : <TemplatesBoard navigate={navigate} />}
    {creating && <TeamActionDialog key={tab} wide={!teams} title={action} onClose={() => setCreating(false)}>
      {({ busy, onCancel, run }) => teams
        ? <TeamForm busy={busy} onCancel={onCancel} onSave={input => void run(async () => {
          const team = await api.createTeam(input);
          rememberTeam(team);
          navigate({ view: "team", teamId: team.id, initialTitle: team.name });
        })} />
        : <TemplateForm busy={busy} onCancel={onCancel} onSave={input => void run(async () => {
          const template = await api.saveRoleTemplate(input);
          rememberRoleTemplate(template);
          navigate({ view: "role-template", templateId: template.id, initialTitle: template.template_name });
        })} />}
    </TeamActionDialog>}
  </div>;
}

function TeamsBoard({ navigate }: { navigate: (route: Route) => void }) {
  const { value, error, retry } = useTeamRead(teamCatalogResource, "catalog");
  const entries = value?.teams.map((team): BoardEntry => {
    const members = new Set(team.positions.flatMap(position => position.members));
    const vacant = team.positions.filter(position => !position.members.length).length;
    return {
      id: team.id, name: team.name, description: team.description,
      meta: [`${team.positions.length} 个职位`, `${members.size} 名成员`, vacant ? `${vacant} 个空缺` : ""].filter(Boolean).join(" · "),
      category: !team.positions.length ? "empty" : vacant ? "vacant" : "filled",
      search: [team.name, team.description, ...team.positions.map(position => position.name)],
      route: { view: "team", teamId: team.id, initialTitle: team.name },
    };
  });
  return <DirectoryBoard tab="teams" label="团队" icon="team" entries={entries} navigate={navigate}
    warnings={value?.unreadable_teams} error={error} retry={retry} searchHint="名称、目标或职位" />;
}

function TemplatesBoard({ navigate }: { navigate: (route: Route) => void }) {
  const { value, error, retry } = useTeamRead(roleTemplateCatalogResource, "catalog");
  const entries = value?.templates.map((template): BoardEntry => ({
    id: template.id, name: template.template_name, description: template.description, meta: template.name,
    category: template.prompt.trim() ? "written" : "blank",
    search: [template.template_name, template.name, template.description, template.prompt],
    route: { view: "role-template", templateId: template.id, initialTitle: template.template_name },
  }));
  return <DirectoryBoard tab="templates" label="职位模板" icon="file" entries={entries} navigate={navigate}
    warnings={value?.unreadable_templates} error={error} retry={retry} searchHint="模板名称、职位、简介或提示词" />;
}

function DirectoryBoard({ tab, label, icon, entries, searchHint, navigate, warnings, error, retry }: {
  tab: TeamRolesTab; label: string; icon: IconName; entries?: BoardEntry[]; searchHint: string;
  navigate: (route: Route) => void; warnings?: string[]; error: string; retry: () => void;
}) {
  const key = `team-roles.${tab}`;
  const [query, setQuery] = useViewState(`${key}.query`, "");
  const [mode, setMode] = useViewPreference<BoardMode>(`${key}.mode`, "cards", (value): value is BoardMode => value === "cards" || value === "list");
  const scrollRef = useViewScroll(`${key}.scroll`, entries !== undefined);
  const { label: filterLabel, options } = boardFilters[tab];
  const [category, setCategory] = useViewPreference(`${key}.category`, "all",
    (value): value is string => options.some(option => option.value === value));
  const term = query.trim().toLocaleLowerCase();
  const filtered = Boolean(term) || category !== "all";
  const rows = entries?.filter(entry => (category === "all" || entry.category === category)
    && entry.search.some(value => value.toLocaleLowerCase().includes(term)));
  return <div className="board-scroll" ref={scrollRef}>
    <BoardToolbar searchLabel={`搜索${label}`} placeholder={`搜索${label}…（${searchHint}）`} query={query} onQueryChange={setQuery}>
      <div className="toolbar ws-controls">
        <div className="ws-controls-group">
          <div className="ws-control">
            <span className="muted small">{filterLabel}</span>
            <CustomSelect ariaLabel={filterLabel} value={category} onChange={setCategory} options={options} />
          </div>
          {(query || category !== "all") && <button type="button" className="btn ghost icon-button small" aria-label="清除筛选" title="清除筛选"
            onClick={() => { setQuery(""); setCategory("all"); }}><Icon name="close" /></button>}
        </div>
        <div className="ws-controls-meta">
          {rows && <span className="muted small">{filtered ? `显示 ${rows.length} / 共 ${entries?.length} 项` : `共 ${rows.length} 项`}</span>}
          <div className="settings-seg icon-seg" role="group" aria-label="展示方式">
            <button type="button" className={mode === "cards" ? "on" : ""} aria-pressed={mode === "cards"} aria-label="卡片视图" title="卡片视图"
              onClick={() => setMode("cards")}><Icon name="grid" /></button>
            <button type="button" className={mode === "list" ? "on" : ""} aria-pressed={mode === "list"} aria-label="列表视图" title="列表视图"
              onClick={() => setMode("list")}><Icon name="list" /></button>
          </div>
        </div>
      </div>
    </BoardToolbar>
    {error && <ReadFailure message={`读取${label}失败。${error}`} retry={retry} />}
    <FileWarnings failures={warnings ?? []} message={`以下${label}无法读取。`} />
    <BoardLoading loading={entries === undefined && !error} viewMode={mode} />
    {rows?.length === 0 && <EmptyState title={filtered ? `没有匹配的${label}` : `还没有${label}。`} />}
    {!!rows?.length && <section key={mode} className={mode === "cards" ? "ws-grid board-grid" : "board-list"} aria-label={`${label}列表`}>
      {rows.map(entry => mode === "cards"
        ? <article key={entry.id} className="ws-card full" onClick={event => {
          if (event.target instanceof Element && !event.target.closest("button, a")) navigate(entry.route);
        }}>
          <div className="ws-card-head"><button type="button" className="ws-card-title board-card-open" title={entry.name}
            onClick={() => navigate(entry.route)}><Icon name={icon} /><span className="truncate">{entry.name}</span></button></div>
          <div className="ws-card-body">{entry.description && <p className="ws-card-desc" title={entry.description}>{entry.description}</p>}</div>
          <div className="ws-card-meta"><span className="muted small">{entry.meta}</span></div>
        </article>
        : <article key={entry.id} className="board-list-row">
          <button type="button" className="board-row-open" aria-label={entry.name} onClick={() => navigate(entry.route)}>
            <span className="board-list-title" title={entry.name}><Icon name={icon} /><span>{entry.name}</span></span>
            <span className="board-list-meta">
              {entry.meta && <span>{entry.meta}</span>}
              {entry.description && <span className="board-list-description" title={entry.description}>{entry.description}</span>}
            </span>
          </button>
        </article>)}
    </section>}
  </div>;
}
