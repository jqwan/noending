import type { Route } from "../../app/routes";
import { ReadFailure } from "../../components/ActionDialog";
import BoardLoading from "../../components/BoardLoading";
import BoardToolbar, { boardCount } from "../../components/BoardToolbar";
import { useRefreshSignal } from "../../components/common";
import EmptyState from "../../components/EmptyState";
import Icon from "../../components/Icon";
import Notice from "../../components/Notice";
import { useBoard, byName } from "../../hooks/useBoard";
import { useResourceRead } from "../../hooks/useResourceRead";
import { useViewScroll } from "../../hooks/useViewState";
import type { Idea } from "../../types";
import { formatDateTime } from "../sessions/sessionDisplay";
import { IdeaEditor } from "./IdeaDialogs";
import { ideaProjects, ideasResource, sourceLabel, updateIdeaCatalog } from "./resources";

const NO_PROJECT = "__none__";
const projectValue = (idea: Idea) => idea.project_id ?? NO_PROJECT;

function excerpt(body: string) {
  const [first] = body.trim().split(/\r?\n[ \t]*\r?\n/, 1);
  const text = first.replace(/^(?:#{1,6}|[-+*>])\s+/gm, "").replace(/\s+/g, " ");
  return text.length > 160 ? text.slice(0, 160) + "…" : text;
}

export default function IdeasBoard({ header, creating, onCloseCreate, navigate }: {
  navigate: (route: Route) => void;
  header: (count?: string) => React.ReactNode;
  creating: boolean;
  onCloseCreate: () => void;
}) {
  const { value, error, retry } = useResourceRead(ideasResource, "catalog");
  const { value: projects = [], error: projectError } = useResourceRead(ideaProjects, "projects");
  const board = useBoard("ideas", [{ value: "updated", label: "更新时间", desc: true }, { value: "created", label: "创建时间", desc: true }, byName]);
  const { query, sort, viewMode: mode, active: filtered } = board;
  const scroll = useViewScroll("ideas.scroll", value !== undefined);

  useRefreshSignal(retry);

  const projectOptions = new Map<string, string>();
  for (const project of projects) if (project.visibility === "normal" && !project.is_agent && project.id !== "noending-system") {
    projectOptions.set(project.id, project.name);
  }
  for (const idea of value ?? []) if (idea.project_id) projectOptions.set(idea.project_id, idea.project_name ?? "已移除项目");
  const projectFilter = [{ value: NO_PROJECT, label: "无项目" },
    ...[...projectOptions].sort((a, b) => a[1].localeCompare(b[1], "zh-Hans")).map(([id, name]) => ({ value: id, label: name }))];
  const term = query.trim().toLocaleLowerCase();
  const rows = value?.filter(idea => board.match("project", projectValue(idea))
    && [idea.id, idea.title, idea.body, idea.project_name ?? "", sourceLabel(idea)]
      .some(text => text.toLocaleLowerCase().includes(term)));
  rows?.sort((a, b) => sort === "name" ? a.title.localeCompare(b.title, "zh-Hans")
    : (sort === "created" ? b.created_at.localeCompare(a.created_at) : b.updated_at.localeCompare(a.updated_at)));
  if (board.reverse) rows?.reverse();

  const open = (idea: Idea) => navigate({ view: "idea", ideaId: idea.id, initialTitle: idea.title });

  return <>{header(boardCount(rows?.length, value?.length, filtered))}
    <div className="board-scroll" ref={scroll}>
      <BoardToolbar board={board} searchLabel="搜索想法" placeholder="搜索标题、正文、来源或 ID"
        groups={[{ key: "project", label: "项目", options: projectFilter }]}/>
      {error && <ReadFailure message={`读取想法失败。${error}`} retry={retry} />}
      {projectError && <Notice tone="warning">读取项目失败。{projectError}</Notice>}
      <BoardLoading loading={value === undefined && !error} viewMode={mode} />
      {rows?.length === 0 && <EmptyState title={filtered ? "没有匹配的想法" : "还没有想法"} />}
      {!!rows?.length && <section className={mode === "cards" ? "ws-grid board-grid" : "board-list"} aria-label="想法列表">
        {rows.map(idea => {
          const description = excerpt(idea.body);
          const meta = <span className="truncate" title={`创建于 ${formatDateTime(idea.created_at)}`}>
            {idea.project_name || "无项目"} · {sourceLabel(idea)} · <time dateTime={idea.updated_at}>{formatDateTime(idea.updated_at)}</time>
          </span>;
          return mode === "cards" ? <article key={idea.id} className="ws-card full" onClick={event => {
            if (event.target instanceof Element && !event.target.closest("button")) open(idea);
          }}>
            <div className="ws-card-head">
              <button type="button" className="ws-card-title board-card-open" title={idea.title}
                onClick={() => open(idea)}><Icon name="bulb" /><span className="truncate">{idea.title}</span></button>
            </div>
            <div className="ws-card-body">{description && <p className="ws-card-desc">{description}</p>}</div>
            <div className="ws-card-meta">{meta}</div>
          </article> : <article key={idea.id} className="board-list-row">
            <button type="button" className="board-row-open" aria-label={idea.title} onClick={() => open(idea)}>
              <span className="board-list-title" title={idea.title}><Icon name="bulb" /><span>{idea.title}</span></span>
              <span className="board-list-meta">{meta}
                {description && <span className="board-list-description">{description}</span>}
              </span>
            </button>
          </article>;
        })}
      </section>}
    </div>
    {creating && <IdeaEditor onClose={onCloseCreate} onSaved={saved => {
      updateIdeaCatalog(saved);
      open(saved);
    }} />}
  </>;
}
