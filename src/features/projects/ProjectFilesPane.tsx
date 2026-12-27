import { FileSource, type ProjectFileSource } from "./projectFileSource";
import { useContext, useEffect, useId, useLayoutEffect, useMemo, useRef, useState, type CSSProperties, type ReactNode } from "react";
import { createPortal } from "react-dom";
import { api } from "../../api";
import GitChanges, { GitMark } from "../git/GitChanges";
import { useFileGit, useFileRoot } from "../git/useFileGit";
import CustomSelect from "../../components/CustomSelect";
import CompactPath from "../../components/CompactPath";
import { submitsOnEnter } from "../../components/common";
import { useLoadingDelay } from "../../hooks/useLoadingDelay";
import { useViewState, viewState } from "../../hooks/useViewState";
import EmptyState from "../../components/EmptyState";
import Icon from "../../components/Icon";
import Notice from "../../components/Notice";
import type { ProjectFileListing, ProjectFileRoots, WorkspacePath } from "../../types";
import ProjectFileName from "./ProjectFileName";
import { focusFileRow, navigateFileTree } from "./projectFileTree";
import ProjectFileReader, { formatFilePath, type FileLocation, type FileJump } from "./ProjectFileReader";
import { resolveProjectFileLocation } from "./projectFileLocations";
import "./projectFiles.css";

type FileAddress = { rootId: string; path: string[] };
type TreeContext = {
  projectId: string;
  mark: (rootId: string, path: string[]) => string | undefined;
  selected: string | undefined;
  route: Map<string, string>;
  expanded: Record<string, boolean>;
  defaultExpanded: Set<string>;
  onToggle: (key: string, expanded: boolean) => void;
  onSelect: (file: FileAddress) => void;
};

function fileKey({ rootId, path }: FileAddress) {
  return JSON.stringify([rootId, ...path]);
}

function fileRoute({ rootId, path }: FileAddress) {
  return new Map(path.map((name, depth) => [fileKey({ rootId, path: path.slice(0, depth) }), name]));
}

function indentation(depth: number): CSSProperties {
  return { "--file-depth": Math.min(depth, 8) } as CSSProperties;
}

function ReadFailure({ error, retry }: { error: string; retry: (button: HTMLButtonElement) => void }) {
  return <div className="project-files-error">
    <Notice>{error}</Notice>
    <button className="btn small" type="button" tabIndex={-1} onClick={event => retry(event.currentTarget)}>重试</button>
  </div>;
}

function DirectoryListing({ rootId, path, tree }: FileAddress & { tree: TreeContext }) {
  const { projectId, selected, onSelect } = tree;
  const reads = useContext(FileSource) ?? api;
  const [request, setRequest] = useState({ cursor: null as string | null });
  const [listing, setListing] = useState<ProjectFileListing | null>(null);
  const [status, setStatus] = useState<{ loading: boolean; error: string | null }>({ loading: true, error: null });

  const loading = useLoadingDelay(status.loading);
  const listRef = useRef<HTMLUListElement>(null);
  const focusAfterPage = useRef<number | null>(null);
  const target = tree.route.get(fileKey({ rootId, path }));

  useEffect(() => {
    let active = true;
    reads.listProjectFiles(projectId, rootId, path, request.cursor).then(page => {
      if (!active) return;
      setListing(previous => {
        if (!previous || request.cursor === null) return page;
        const entries = new Map(previous.entries.map(entry => [entry.name, entry]));
        for (const entry of page.entries) entries.set(entry.name, entry);
        return { entries: [...entries.values()], next_cursor: page.next_cursor };
      });
      setStatus({ loading: false, error: null });
    }, error => {
      if (active) setStatus({ loading: false, error: String(error) });
    });
    return () => { active = false; };
  }, [projectId, rootId, path, request, reads]);

  // A resolved location can sit past the first page. Only follow its own ancestors.
  useEffect(() => {
    if (target && !status.loading && !status.error && listing?.next_cursor && listing.next_cursor !== request.cursor
      && !listing.entries.some(entry => entry.name === target) && !listRef.current?.closest("[hidden]")) {
      load(listing.next_cursor);
    }
  }, [target, listing, request.cursor, status, tree.expanded]);

  useLayoutEffect(() => {
    const list = listRef.current;
    if (!list || status.loading || focusAfterPage.current === null) return;
    const start = focusAfterPage.current;
    focusAfterPage.current = null;
    if (document.activeElement !== document.body || list.closest("[hidden]")) return;
    const rows = list.querySelectorAll<HTMLButtonElement>(":scope > li > button, :scope > li > .project-files-error > button");
    const target = rows[start] ?? rows[rows.length - 1] ?? list.parentElement?.previousElementSibling;
    if (target instanceof HTMLButtonElement) target.focus();
  }, [status]);

  function load(cursor: string | null, button?: HTMLButtonElement) {
    // A retry or page button disappears while loading. Keep keyboard navigation
    // at the start of the new page unless the user already moved elsewhere.
    focusAfterPage.current = button && document.activeElement === button
      ? listing?.entries.filter(entry => entry.kind !== "unavailable").length ?? 0 : null;
    setStatus({ loading: true, error: null });
    setRequest({ cursor });
  }

  return <ul ref={listRef} aria-busy={status.loading} aria-label={path[path.length - 1] ?? "根目录内容"}>
    {listing?.entries.map(entry => {
      if (entry.kind === "directory") return <DirectoryBranch key={entry.name}
        tree={tree} rootId={rootId} parentPath={path} name={entry.name} title={entry.name} />;
      const address = { rootId, path: [...path, entry.name] };
      const rowStyle = indentation(address.path.length);
      const current = selected === fileKey(address);
      return <li key={entry.name}>
        {entry.kind === "unavailable" ? (
          <div className="project-files-row project-files-leaf project-files-unavailable" style={rowStyle} title={`${entry.name} · 不可打开`}>
            <Icon name="lock" />
            <ProjectFileName name={entry.name} />
            <span className="small muted">不可打开</span>
          </div>
        ) : (
          <button type="button" className="btn ghost small project-files-row project-files-leaf" title={entry.name}
            tabIndex={-1} aria-label={entry.name} style={rowStyle} aria-current={current ? "true" : undefined}
            ref={current ? revealSelection : undefined}
            onClick={() => onSelect(address)}>
            <Icon name="file" />
            <ProjectFileName name={entry.name} />
            <GitMark code={tree.mark(rootId, address.path)} />
          </button>
        )}
      </li>;
    })}
    {listing?.entries.length === 0 && listing.next_cursor === null && (
      <li className="project-files-directory-status small muted" style={indentation(path.length + 1)}>空目录</li>
    )}
    {status.loading && loading && <li className="project-files-directory-status small muted" style={indentation(path.length + 1)}>
      <span role="status">正在读取目录…</span>
    </li>}
    {status.error && <li className="project-files-directory-status" style={indentation(path.length + 1)}>
      <ReadFailure error={status.error} retry={button => load(request.cursor, button)} />
    </li>}
    {!status.loading && !status.error && listing?.next_cursor != null && (
      <li className="project-files-directory-status" style={indentation(path.length + 1)}>
        <button type="button" tabIndex={-1} className="btn ghost small" onClick={event => load(listing.next_cursor, event.currentTarget)}>加载更多</button>
      </li>
    )}
  </ul>;
}

function revealSelection(row: HTMLButtonElement | null) {
  if (row && !row.closest("[hidden]")) row.scrollIntoView?.({ block: "nearest" });
}

function DirectoryBranch({ tree, rootId, parentPath, name, title, rootLabel, missing = false }: {
  tree: TreeContext;
  rootId: string;
  parentPath: string[];
  name?: string;
  title: string;
  rootLabel?: ReactNode;
  missing?: boolean;
}) {
  const path = useMemo(() => name === undefined ? parentPath : [...parentPath, name], [parentPath, name]);
  const key = fileKey({ rootId, path });
  const expanded = tree.expanded[key] ?? tree.defaultExpanded.has(key);
  // Keep a directory listing mounted after its first expansion while the pane is open.
  const [visited, setVisited] = useState(false);
  useEffect(() => {
    if (expanded) setVisited(true);
  }, [expanded]);
  const listingId = useId();

  return <li className={name === undefined ? "project-files-root" : undefined}>
    <button type="button" tabIndex={-1} className="btn ghost small project-files-row" style={indentation(path.length)}
      aria-expanded={expanded} aria-controls={listingId} title={title}
      onClick={() => tree.onToggle(key, !expanded)}>
      <Icon name={expanded ? "chevronDown" : "chevronRight"} className="project-files-chevron" />
      <Icon name={expanded ? "folderOpen" : "folder"} />
      <span className="project-files-name">{rootLabel ?? <bdi dir="ltr">{name}</bdi>}</span>
      {name && <GitMark code={tree.mark(rootId, path)} />}
      {missing && <span className="badge warn">上次检查缺失</span>}
    </button>
    <div id={listingId} className="project-files-branch" style={indentation(path.length)} hidden={!expanded}>
      {(expanded || visited) && <DirectoryListing tree={tree} rootId={rootId} path={path} />}
    </div>
  </li>;
}

const ROOT_PATH: string[] = [];

export type ProjectFileOpenRequest =
  | { sequence: number; text: string; cwd?: string | null; rootId?: never }
  | { rootId: string; changes?: boolean; sequence?: never; text?: never; cwd?: never };

interface ProjectFilesPaneProps {
  visible?: boolean;
  reads?: ProjectFileSource;
  project: ProjectFileRoots;
  scopeKey: string;
  cwd?: string | null;
  request?: ProjectFileOpenRequest | null;
  pathActions?: HTMLElement | null;
}

type ReadingState = { current: FileLocation | null; previous: FileJump[]; showReader: boolean };
type LocationLookup = { text: string; cwd?: string | null; sequence?: number };
type LookupState = { error: string } | { candidates: FileLocation[] };

const emptyReading: ReadingState = { current: null, previous: [], showReader: false };

function sameLocation(a: FileLocation, b: FileLocation) {
  return fileKey(a) === fileKey(b) && a.line === b.line && a.column === b.column;
}

/** Use displayed workspace paths only to seed the tree; every request still uses
 * the registered root ID and the host validates the path. */
export function directoryForCwd(roots: WorkspacePath[], cwd: string | null | undefined): FileAddress | undefined {
  if (!cwd) return undefined;
  let preferred: FileAddress | undefined;
  for (const root of roots) {
    const windows = /^(?:[a-z]:|\\\\)/i.test(root.canonical_path);
    const normalize = (path: string) => (windows ? path.replaceAll("\\", "/") : path).replace(/\/+$/, "");
    const base = normalize(root.canonical_path);
    const target = normalize(cwd);
    const relativeMatch = (value: string) => windows ? value.toLowerCase() : value;
    if (relativeMatch(target) === relativeMatch(base)) {
      return { rootId: root.id, path: [] };
    }
    if (!relativeMatch(target).startsWith(relativeMatch(base) + "/")) continue;
    const path = target.slice(base.length + 1).split("/");
    if (path.some(name => !name || name === "." || name === "..")) continue;
    if (!preferred || path.length < preferred.path.length) preferred = { rootId: root.id, path };
  }
  return preferred;
}

export function ProjectFilesPane(props: ProjectFilesPaneProps) {
  return <FileSource.Provider value={props.reads}>
    <ScopedProjectFilesPane key={JSON.stringify([props.project.project.id, props.scopeKey, Boolean(props.reads)])} {...props} />
  </FileSource.Provider>;
}

function ScopedProjectFilesPane({ visible = true, reads, project, scopeKey, cwd, request, pathActions }: ProjectFilesPaneProps) {
  const projectId = project.project.id;
  const roots = useMemo(() => [...project.workspace_paths].sort((a, b) =>
    Number(b.git_kind === "main") - Number(a.git_kind === "main")
    || a.canonical_path.localeCompare(b.canonical_path)), [project.workspace_paths]);
  const rootIds = JSON.stringify(roots.map(root => root.id));
  const initialRoot = roots.find(root => root.exists) ?? roots[0];
  const cwdRoot = useMemo(() => directoryForCwd(roots, cwd), [roots, cwd]);
  const choice = useFileRoot(projectId, scopeKey, visible && !reads, cwdRoot?.rootId ?? initialRoot?.id);
  const selectedDirectory = roots.find(item => item.id === choice.selected);
  const requestedRoot = !reads && (scopeKey.startsWith("project:") ||
    (scopeKey.startsWith("session:") && request?.rootId && request.changes && choice.resolved)) ? request?.rootId : undefined;
  const [opened, setOpened] = useState<ProjectFileOpenRequest>();
  const opening = !!requestedRoot && opened !== request;
  const waitingForRoot = !selectedDirectory && !!choice.selected &&
    (choice.selected === choice.active || choice.selected === requestedRoot);
  const root = selectedDirectory ?? roots.find(item => item.id === choice.active) ?? initialRoot;
  const rootId = root?.id ?? "";
  const treeRoots = waitingForRoot ? [] : !reads && (choice.active || choice.preferred) ? [root] : roots;
  const git = useFileGit(projectId, rootId, visible && !reads && choice.resolved && !waitingForRoot && !opening);
  const [changes, setChanges] = useState(false);
  const [revision, setRevision] = useState(0);
  const showingChanges = !!(changes && !reads && !waitingForRoot && git.status);
  const baseKey = `project.files.reading.${JSON.stringify([projectId, scopeKey])}`;
  const readingKey = choice.active ? `${baseKey}.worktree.${choice.active}` : baseKey;
  const [reading, setReading] = useViewState(readingKey, emptyReading);
  const [recent, setRecent] = useViewState<FileAddress[]>(`${readingKey}.recent`, []);
  const [expanded, setExpanded] = useViewState<Record<string, boolean>>(`project.files.tree.${projectId}`, {});
  const [treeHidden, setTreeHidden] = useViewState(`${readingKey}.treeHidden`, false);
  const [treeFocused, setTreeFocused] = useState(false);
  const treeId = useId();
  const [pathOpen, setPathOpen] = useState(false);
  const pathFormId = useId();
  const pathButton = useRef<HTMLButtonElement>(null);
  const pathField = useRef<HTMLInputElement>(null);
  const [pathInput, setPathInput] = useState("");
  const [lookup, setLookup] = useState<LocationLookup | null>(null);
  const locating = useLoadingDelay(lookup !== null);
  const [lookupResult, setLookupResult] = useState<LookupState | null>(null);
  const [handledRequest, setHandledRequest] = useViewState<number | null>(`${baseKey}.request`, null);
  const [jump, setJump] = useState<FileJump | null>(null);
  const startedRequest = useRef<number | undefined>(undefined);
  const treeRef = useRef<HTMLDivElement>(null);
  const previewRef = useRef<HTMLElement>(null);
  const nextFocus = useRef<"reader" | "location" | "tree" | null>(null);

  const current = reading.current;
  const selected = current ? fileKey(current) : undefined;
  const route = useMemo(() => current ? fileRoute(current) : new Map<string, string>(), [current?.rootId, current?.path]);
  const scrollKey = `${readingKey}.scroll.${selected}`;
  const selectedRoot = current && roots.find(root => root.id === current.rootId);
  const showReader = Boolean(reading.showReader && selectedRoot);

  const defaultExpanded = useMemo(() => {
    const defaults = new Set<string>();
    const preferred = cwdRoot?.rootId === rootId ? cwdRoot : { rootId, path: ROOT_PATH };
    for (const directory of [preferred, current && { rootId: current.rootId, path: current.path.slice(0, -1) }]) {
      if (!directory) continue;
      for (let depth = 0; depth <= directory.path.length; depth++) {
        defaults.add(fileKey({ rootId: directory.rootId, path: directory.path.slice(0, depth) }));
      }
    }
    return defaults;
  }, [rootId, cwdRoot, current]);

  function dismissLookup() {
    if (lookup?.sequence !== undefined) setHandledRequest(lookup.sequence);
    setLookup(null);
    setLookupResult(null);
  }

  function expandTo(location: FileLocation) {
    const parents = [...fileRoute(location).keys()];
    setExpanded(old => {
      if (!parents.some(key => old[key] === false)) return old;
      const next = { ...old };
      for (const key of parents) delete next[key];
      return next;
    });
  }

  function openFile(location: FileLocation, explicitPosition: boolean) {
    setChanges(false);
    if (location.rootId !== rootId) choice.select(location.rootId);
    if (explicitPosition) expandTo(location);
    setRecent(old => [location, ...old.filter(item => fileKey(item) !== fileKey(location))].slice(0, 5));
    const content = previewRef.current?.querySelector<HTMLElement>(".project-files-content");
    const scroll = content?.getClientRects().length ? { top: content.scrollTop, left: content.scrollLeft }
      : viewState.get(scrollKey) as FileJump["scroll"];
    dismissLookup();
    setPathOpen(false);
    nextFocus.current = explicitPosition ? "location" : "reader";
    setJump(explicitPosition ? { location } : null);
    setReading(previous => {
      if (previous.current && (explicitPosition
        ? sameLocation(previous.current, location)
        : fileKey(previous.current) === fileKey(location))) {
        return { ...previous, showReader: true };
      }
      return {
        current: location,
        previous: previous.current ? [...previous.previous.slice(-49), { location: previous.current, scroll }] : previous.previous,
        showReader: true,
      };
    });
  }

  function closeFile() {
    dismissLookup();
    setTreeHidden(false);
    setJump(null);
    nextFocus.current = "tree";
    setReading(emptyReading);
  }

  function showTree() {
    if (current) expandTo(current);
    setTreeHidden(false);
    nextFocus.current = "tree";
    setReading(previous => ({ ...previous, showReader: false }));
  }

  const history = reading.previous.filter(entry => roots.some(root => root.id === entry.location.rootId));

  function back() {
    const entry = history[history.length - 1];
    if (!entry) return;
    dismissLookup();
    setPathOpen(false);
    choice.select(entry.location.rootId);
    expandTo(entry.location);
    nextFocus.current = "location";
    setJump(entry);
    setReading({ current: entry.location, previous: history.slice(0, -1), showReader: true });
  }

  function startLookup(value: LocationLookup) {
    if (lookup?.sequence !== undefined) setHandledRequest(lookup.sequence);
    setLookupResult(null);
    setLookup(value);
  }

  // An outstanding path lookup belongs to the assignment that started it.
  const previousReadingKey = useRef(readingKey);
  useLayoutEffect(() => {
    if (previousReadingKey.current === readingKey) return;
    previousReadingKey.current = readingKey;
    dismissLookup();
    setJump(null);
  }, [readingKey]);

  const requestSequence = request?.sequence;
  const requestText = request?.text;
  const requestCwd = request?.cwd;
  useEffect(() => {
    if (requestSequence === undefined || requestText === undefined
      || handledRequest === requestSequence || startedRequest.current === requestSequence) return;
    startedRequest.current = requestSequence;
    setChanges(false);
    setPathOpen(false);
    setPathInput(requestText);
    startLookup({ text: requestText, cwd: requestCwd === undefined ? cwd : requestCwd, sequence: requestSequence });
  }, [requestSequence, requestText, requestCwd, cwd, handledRequest, setHandledRequest]);

  // The lookup can be superseded by a newer request, a direct tree selection or a scope change.
  useEffect(() => {
    if (!lookup || reads) return;
    let active = true;
    resolveProjectFileLocation(project, lookup.text, lookup.cwd).then(candidates => {
      if (!active) return;
      candidates = candidates.filter(candidate => roots.some(root => root.id === candidate.rootId));
      if (candidates.length === 1) {
        openFile(candidates[0], true);
      } else {
        if (lookup.sequence !== undefined) setHandledRequest(lookup.sequence);
        setLookup(null);
        setPathOpen(true);
        setLookupResult(candidates.length > 1 ? { candidates } : { error: "在当前项目的工作目录中找不到此文件。" });
      }
    }, error => {
      if (!active) return;
      if (lookup.sequence !== undefined) setHandledRequest(lookup.sequence);
      setLookup(null);
      setPathOpen(true);
      setLookupResult({ error: error instanceof Error ? error.message : String(error) });
    });
    return () => { active = false; };
    // Only inputs to resolution should restart a request. Reader state uses functional updates.
  }, [lookup, projectId, rootIds]);

  useLayoutEffect(() => {
    const action = nextFocus.current;
    nextFocus.current = null;
    const tree = treeRef.current;
    const preview = previewRef.current;
    if (showReader && (action === "location" || (action === "reader" && tree?.getClientRects().length === 0))) {
      const target = preview?.querySelector<HTMLElement>(".project-files-content")
        ?? preview?.querySelector<HTMLElement>(".project-files-reader") ?? preview;
      target?.focus({ preventScroll: true });
      revealSelection(tree?.querySelector<HTMLButtonElement>('[aria-current="true"]') ?? null);
    } else if (action === "tree" && tree) {
      focusFileRow(tree);
    }
  });

  useLayoutEffect(() => {
    if (pathOpen) {
      pathField.current?.focus({ preventScroll: true });
      pathField.current?.select();
    }
  }, [pathOpen]);

  function closePath() {
    dismissLookup();
    setPathOpen(false);
    pathButton.current?.focus({ preventScroll: true });
  }

  const tree: TreeContext = {
    projectId, selected, route, expanded, defaultExpanded,
    mark: (id, path) => !reads && rootId === id ? git.marks.get(path.join("/")) : undefined,
    onToggle: (key, state) => setExpanded(old => ({ ...old, [key]: state })),
    onSelect: address => openFile({ ...address, line: 1, column: 1 }, false),
  };

  // Consume a directory jump once, without resolving paths or reading a fallback root.
  useLayoutEffect(() => {
    if (!opening || !requestedRoot || !request) return;
    setOpened(request);
    setChanges(!!(request.rootId && request.changes));
    setPathOpen(false);
    changeRoot(requestedRoot, true);
    nextFocus.current = "tree";
  }, [opening, requestedRoot, request]);

  if (opening) return null;
  if (roots.length === 0) return <EmptyState title="此项目尚未登记工作目录" />;

  function changeRoot(id: string, force = false) {
    if (!force && id === rootId && !waitingForRoot) return;
    choice.select(id);
    dismissLookup();
    setReading(emptyReading);
    setTreeHidden(false);
    setJump(null);
    // A root choice is local to this pane. Do not expand it in other sessions.
    setExpanded(old => {
      const next = { ...old };
      delete next[fileKey({ rootId: id, path: ROOT_PATH })];
      return next;
    });
  }

  function refresh(tree: boolean) {
    git.refresh();
    if (tree) setRevision(n => n + 1);
  }

  const recentFiles = selectedRoot ? [] : recent.flatMap(item => {
    const root = roots.find(candidate => candidate.id === item.rootId);
    if (!root?.exists) return [];
    const label = roots.length > 1 ? formatFilePath(root.canonical_path, item.path) : item.path.join("/");
    return [{ item, label }];
  });
  const pathAction = !reads && <button type="button" ref={pathButton} className="btn ghost small open-file-path" aria-label="打开路径"
    title="打开文件路径或路径中的行号" aria-expanded={pathOpen} aria-controls={pathFormId}
    onClick={() => pathOpen ? closePath() : setPathOpen(true)}><Icon name="folderOpen" /><span>打开路径…</span></button>;

  return <div className="project-files-pane">
    {!reads && (roots.length > 1 || waitingForRoot || git.status || git.error || choice.error) && <div className="git-toolbar">
      {(roots.length > 1 || waitingForRoot) && <CustomSelect ariaLabel="工作目录" value={waitingForRoot ? "" : rootId}
        placeholder={requestedRoot ? "选择工作目录" : "等待事项工作树"} prefix={!waitingForRoot && rootId === choice.active ? <Icon name="git" /> : undefined}
        onChange={changeRoot}
        options={roots.map(item => ({ value: item.id, label: item.canonical_path, icon: item.id === choice.active ? "git" : "folder" }))}
        renderLabel={path => <CompactPath path={path} />} />}
      {choice.error && <button type="button" className="btn ghost small icon-button" aria-label="重试读取事项工作树"
        title={choice.error} onClick={choice.retry}><Icon name="info" /></button>}
      {!waitingForRoot && git.status && <div className="settings-seg" role="group" aria-label="文件视图">
        <button type="button" className={!changes ? "on" : ""} aria-pressed={!changes} onClick={() => setChanges(false)}>目录</button>
        <button type="button" className={changes ? "on" : ""} aria-pressed={changes} aria-label="变更"
          title={git.status.branch || "分离 HEAD"} onClick={() => setChanges(true)}>
          <Icon name="git" />变更 {git.status.changes.length}{git.status.truncated && "+"}
        </button>
      </div>}
      {!waitingForRoot && (git.status || git.error) && <button type="button" className="btn ghost small icon-button" disabled={git.loading}
        aria-label="刷新 Git 状态" title={git.error || "刷新 Git 状态和文件目录"} onClick={() => refresh(true)}>
        <Icon name={git.error ? "info" : "refresh"} />
      </button>}
    </div>}
    {waitingForRoot && <Notice tone="info">{requestedRoot ? "该工作目录尚未登记或已移除，请选择其他目录。" : "正在等待事项工作树登记到项目目录。"}</Notice>}
    {pathActions === undefined && pathAction}
    {pathActions && createPortal(pathAction, pathActions)}
    <div id={pathFormId} hidden={!pathOpen} className="project-files-lookup" onKeyDown={event => {
      if (event.key === "Escape") {
        event.stopPropagation();
        if (!event.nativeEvent.isComposing) closePath();
      }
    }}>
      <form className="project-files-location" onSubmit={event => {
        event.preventDefault();
        if (pathInput.trim()) startLookup({ text: pathInput, cwd: choice.active || rootId !== (cwdRoot?.rootId ?? initialRoot?.id) ? root.canonical_path : cwd });
      }}>
        <input ref={pathField} aria-label="项目文件位置" type="text" placeholder="粘贴文件路径，可带行号" value={pathInput}
          onChange={event => { dismissLookup(); setPathInput(event.target.value); }}
          onKeyDown={event => { if (event.key === "Enter" && !submitsOnEnter(event)) event.preventDefault(); }} />
        <button type="submit" className="btn small" disabled={!pathInput.trim() || Boolean(lookup)}>打开</button>
      </form>
      {lookupResult && "error" in lookupResult && <Notice>{lookupResult.error}</Notice>}
      {lookupResult && "candidates" in lookupResult && <div className="project-files-candidates">
        <p className="small muted">多个工作目录包含此文件，请选择：</p>
        <ul>{lookupResult.candidates.map(candidate => {
          const root = roots.find(item => item.id === candidate.rootId);
          if (!root) return null;
          const fullPath = formatFilePath(root.canonical_path, candidate.path);
          return <li key={fileKey(candidate)}>
            <button type="button" className="btn ghost small" title={fullPath} onClick={() => openFile(candidate, true)}>
              <Icon name="file" /><CompactPath path={fullPath} />
            </button>
          </li>;
        })}</ul>
      </div>}
    </div>
    {lookup && locating && <div role="status" className="project-files-locating small">
      正在定位文件…
      <button type="button" className="btn small ghost" onClick={closePath}>取消</button>
    </div>}
    {showingChanges && git.status && <GitChanges key={rootId} projectId={projectId} rootId={rootId} scopeKey={scopeKey}
      status={git.status} visible={visible} loading={git.loading} refresh={refresh} />}
    <div className="project-files" hidden={showingChanges || waitingForRoot} data-reading={showReader} data-empty={!selectedRoot} data-tree-hidden={Boolean(treeHidden && selectedRoot)}>
      <div className="project-files-tree" id={treeId} role="region" aria-label="文件目录"
        tabIndex={treeFocused ? -1 : 0} ref={treeRef} onKeyDown={navigateFileTree}
        onFocus={event => {
          setTreeFocused(true);
          if (event.target === event.currentTarget) focusFileRow(event.currentTarget);
        }}
        onBlur={event => { if (!event.currentTarget.contains(event.relatedTarget)) setTreeFocused(false); }}>
        {!selectedRoot && recentFiles.length > 0 && <div className="project-files-recent" role="group" aria-label="最近打开">
          <div className="small muted">最近打开</div>
          {recentFiles.map(({ item, label }) => <button key={fileKey(item)} type="button" tabIndex={-1}
            className="btn ghost small" title={label} onClick={() => {
              const location = { ...item, line: 1, column: 1 };
              expandTo(location);
              openFile(location, false);
              nextFocus.current = "location";
            }}>
            <Icon name="file" /><CompactPath path={label} />
          </button>)}
        </div>}
        <ul aria-label="工作目录" key={revision}>
          {treeRoots.map(root => <DirectoryBranch key={root.id} rootId={root.id} parentPath={ROOT_PATH}
            tree={tree} title={root.canonical_path} rootLabel={<CompactPath path={root.canonical_path} />}
            missing={!root.exists} />)}
        </ul>
      </div>
      <section className="project-files-preview" aria-label="文件预览" ref={previewRef} tabIndex={-1}>
        {current && selectedRoot ? <ProjectFileReader key={selected} projectId={projectId} root={selectedRoot} file={current}
          jump={jump} scrollKey={scrollKey} multipleRoots={roots.length > 1} onShowTree={showTree} onClose={closeFile}
          treeId={treeId} treeHidden={treeHidden} onToggleTree={() => treeHidden ? showTree() : setTreeHidden(true)}
          onBack={history.length ? back : undefined}
          onPosition={(line, column, scroll) => {
            const location = { ...current, line, column };
            if (scroll) setJump({ location });
            setReading(previous => ({ ...previous, current: location }));
          }} /> : null}
      </section>
    </div>
  </div>;
}
