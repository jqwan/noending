import { useEffect, useId, useLayoutEffect, useMemo, useRef, useState, type CSSProperties, type ReactNode } from "react";
import { createPortal } from "react-dom";
import { api } from "../../api";
import CompactPath from "../../components/CompactPath";
import { submitsOnEnter } from "../../components/common";
import { useViewState } from "../../hooks/useViewState";
import EmptyState from "../../components/EmptyState";
import Icon from "../../components/Icon";
import Notice from "../../components/Notice";
import type { ProjectFileListing, ProjectFileRoots, WorkspacePath } from "../../types";
import ProjectFileReader, { formatFilePath, type FileLocation, type FileJump } from "./ProjectFileReader";
import { resolveProjectFileLocation } from "./projectFileLocations";
import "./projectFiles.css";

type FileAddress = { rootId: string; path: string[] };
type TreeContext = {
  projectId: string;
  selected: string | undefined;
  expanded: Record<string, boolean>;
  defaultExpanded: Set<string>;
  onToggle: (key: string, expanded: boolean) => void;
  onSelect: (file: FileAddress) => void;
};

function fileKey({ rootId, path }: FileAddress) {
  return JSON.stringify([rootId, ...path]);
}

function indentation(depth: number): CSSProperties {
  return { "--file-depth": Math.min(depth, 8) } as CSSProperties;
}

function ReadFailure({ error, retry }: { error: string; retry: () => void }) {
  return <div className="project-files-error">
    <Notice>{error}</Notice>
    <button className="btn small" type="button" onClick={retry}>重试</button>
  </div>;
}

function DirectoryListing({ rootId, path, tree }: FileAddress & { tree: TreeContext }) {
  const { projectId, selected, onSelect } = tree;
  const [request, setRequest] = useState({ cursor: null as string | null });
  const [listing, setListing] = useState<ProjectFileListing | null>(null);
  const [status, setStatus] = useState<{ loading: boolean; error: string | null }>({ loading: true, error: null });

  useEffect(() => {
    let active = true;
    api.listProjectFiles(projectId, rootId, path, request.cursor).then(page => {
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
  }, [projectId, rootId, path, request]);

  function load(cursor: string | null) {
    setStatus({ loading: true, error: null });
    setRequest({ cursor });
  }

  return <ul aria-label={path[path.length - 1] ?? "根目录内容"}>
    {listing?.entries.map(entry => {
      if (entry.kind === "directory") return <DirectoryBranch key={entry.name}
        tree={tree} rootId={rootId} parentPath={path} name={entry.name} title={entry.name} />;
      const address = { rootId, path: [...path, entry.name] };
      const rowStyle = indentation(address.path.length);
      return <li key={entry.name}>
        {entry.kind === "unavailable" ? (
          <div className="project-files-row project-files-leaf project-files-unavailable" style={rowStyle} title={entry.name}>
            <Icon name="lock" />
            <bdi dir="ltr" className="project-files-name">{entry.name}</bdi>
            <span className="small muted">不可打开</span>
          </div>
        ) : (
          <button type="button" className="btn ghost small project-files-row project-files-leaf" title={entry.name}
            style={rowStyle} aria-current={selected === fileKey(address) ? "true" : undefined}
            onClick={() => onSelect(address)}>
            <Icon name="file" />
            <bdi dir="ltr" className="project-files-name">{entry.name}</bdi>
          </button>
        )}
      </li>;
    })}
    {listing?.entries.length === 0 && listing.next_cursor === null && (
      <li className="project-files-directory-status small muted" style={indentation(path.length + 1)}>空目录</li>
    )}
    {status.loading && <li className="project-files-directory-status small muted" style={indentation(path.length + 1)}>
      <span role="status">正在读取目录…</span>
    </li>}
    {status.error && <li className="project-files-directory-status" style={indentation(path.length + 1)}>
      <ReadFailure error={status.error} retry={() => load(request.cursor)} />
    </li>}
    {!status.loading && !status.error && listing?.next_cursor != null && (
      <li className="project-files-directory-status" style={indentation(path.length + 1)}>
        <button type="button" className="btn ghost small" onClick={() => load(listing.next_cursor)}>加载更多</button>
      </li>
    )}
  </ul>;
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

  return <li>
    <button type="button" className="btn ghost small project-files-row" style={indentation(path.length)}
      aria-expanded={expanded} aria-controls={listingId} title={title}
      onClick={() => tree.onToggle(key, !expanded)}>
      <Icon name={expanded ? "chevronDown" : "chevronRight"} className="project-files-chevron" />
      <Icon name={expanded ? "folderOpen" : "folder"} />
      <span className="project-files-name">{rootLabel ?? <bdi dir="ltr">{name}</bdi>}</span>
      {missing && <span className="badge warn">上次检查缺失</span>}
    </button>
    <div id={listingId} hidden={!expanded}>
      {(expanded || visited) && <DirectoryListing tree={tree} rootId={rootId} path={path} />}
    </div>
  </li>;
}

const ROOT_PATH: string[] = [];

export interface ProjectFileOpenRequest {
  sequence: number;
  text: string;
  cwd?: string | null;
}

interface ProjectFilesPaneProps {
  project: ProjectFileRoots;
  scopeKey: string;
  cwd?: string | null;
  request?: ProjectFileOpenRequest | null;
  pathActions?: HTMLElement | null;
}

type ReadingState = { current: FileLocation | null; previous: FileLocation[]; showReader: boolean };
type LocationLookup = { text: string; cwd?: string | null; sequence?: number };
type LookupState = { error: string } | { candidates: FileLocation[] };

const emptyReading: ReadingState = { current: null, previous: [], showReader: false };

function sameLocation(a: FileLocation, b: FileLocation) {
  return fileKey(a) === fileKey(b) && a.line === b.line && a.column === b.column;
}

/** Use displayed workspace paths only to seed the tree; every request still uses
 * the registered root ID and the host validates the path. */
function directoryForCwd(roots: WorkspacePath[], cwd: string | null | undefined): FileAddress | undefined {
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
  return <ScopedProjectFilesPane key={JSON.stringify([props.project.project.id, props.scopeKey])} {...props} />;
}

function ScopedProjectFilesPane({ project, scopeKey, cwd, request, pathActions }: ProjectFilesPaneProps) {
  const projectId = project.project.id;
  const roots = useMemo(() => [...project.workspace_paths].sort((a, b) =>
    Number(b.git_kind === "main") - Number(a.git_kind === "main")
    || a.canonical_path.localeCompare(b.canonical_path)), [project.workspace_paths]);
  const readingKey = `project.files.reading.${JSON.stringify([projectId, scopeKey])}`;
  const [reading, setReading] = useViewState(readingKey, emptyReading);
  const [expanded, setExpanded] = useViewState<Record<string, boolean>>(`project.files.tree.${projectId}`, {});
  const [pathOpen, setPathOpen] = useState(false);
  const pathFormId = useId();
  const pathButton = useRef<HTMLButtonElement>(null);
  const pathField = useRef<HTMLInputElement>(null);
  const [pathInput, setPathInput] = useState("");
  const [lookup, setLookup] = useState<LocationLookup | null>(null);
  const [lookupResult, setLookupResult] = useState<LookupState | null>(null);
  const [handledRequest, setHandledRequest] = useViewState<number | null>(`${readingKey}.request`, null);
  const [jump, setJump] = useState<FileJump | null>(null);
  const startedRequest = useRef<number | undefined>(undefined);
  const treeRef = useRef<HTMLDivElement>(null);
  const previewRef = useRef<HTMLElement>(null);
  const nextFocus = useRef<"reader" | "location" | "tree" | null>(null);

  const current = reading.current;
  const selected = current ? fileKey(current) : undefined;
  const selectedRoot = current && roots.find(root => root.id === current.rootId);
  const initialRoot = roots.find(root => root.exists) ?? roots[0];
  const showReader = Boolean(reading.showReader && selectedRoot);

  const defaultExpanded = useMemo(() => {
    const defaults = new Set<string>();
    const preferred = directoryForCwd(roots, cwd) ?? (initialRoot && { rootId: initialRoot.id, path: ROOT_PATH });
    for (const directory of [preferred, current && { rootId: current.rootId, path: current.path.slice(0, -1) }]) {
      if (!directory) continue;
      for (let depth = 0; depth <= directory.path.length; depth++) {
        defaults.add(fileKey({ rootId: directory.rootId, path: directory.path.slice(0, depth) }));
      }
    }
    return defaults;
  }, [roots, cwd, initialRoot, current]);

  function dismissLookup() {
    if (lookup?.sequence !== undefined) setHandledRequest(lookup.sequence);
    setLookup(null);
    setLookupResult(null);
  }

  function openFile(location: FileLocation, explicitPosition: boolean) {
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
        previous: previous.current ? [...previous.previous.slice(-49), previous.current] : previous.previous,
        showReader: true,
      };
    });
  }

  function showTree() {
    nextFocus.current = "tree";
    setReading(previous => ({ ...previous, showReader: false }));
  }

  function back() {
    const location = reading.previous[reading.previous.length - 1];
    if (!location) return;
    dismissLookup();
    setJump({ location });
    setReading({ current: location, previous: reading.previous.slice(0, -1), showReader: true });
  }

  function startLookup(value: LocationLookup) {
    if (lookup?.sequence !== undefined) setHandledRequest(lookup.sequence);
    setLookupResult(null);
    setLookup(value);
  }

  const requestSequence = request?.sequence;
  const requestText = request?.text;
  const requestCwd = request?.cwd;
  useEffect(() => {
    if (requestSequence === undefined || requestText === undefined
      || handledRequest === requestSequence || startedRequest.current === requestSequence) return;
    startedRequest.current = requestSequence;
    setPathOpen(false);
    setPathInput(requestText);
    startLookup({ text: requestText, cwd: requestCwd === undefined ? cwd : requestCwd, sequence: requestSequence });
  }, [requestSequence, requestText, requestCwd, cwd, handledRequest, setHandledRequest]);

  // The lookup can be superseded by a newer request, a direct tree selection or a scope change.
  useEffect(() => {
    if (!lookup) return;
    let active = true;
    resolveProjectFileLocation(project, lookup.text, lookup.cwd).then(candidates => {
      if (!active) return;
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
  }, [lookup, project]);

  useLayoutEffect(() => {
    const action = nextFocus.current;
    nextFocus.current = null;
    const tree = treeRef.current;
    const preview = previewRef.current;
    if (showReader && (action === "location" || (action === "reader" && tree?.getClientRects().length === 0))) {
      const target = preview?.querySelector<HTMLElement>(".project-files-content")
        ?? preview?.querySelector<HTMLElement>(".project-files-reader") ?? preview;
      target?.focus({ preventScroll: true });
    } else if (action === "tree" && !showReader) {
      (tree?.querySelector<HTMLElement>('[aria-current="true"]') ?? tree)?.focus({ preventScroll: true });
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
    projectId, selected, expanded, defaultExpanded,
    onToggle: (key, state) => setExpanded(old => ({ ...old, [key]: state })),
    onSelect: address => openFile({ ...address, line: 1, column: 1 }, false),
  };

  if (roots.length === 0) return <EmptyState title="此项目尚未登记工作目录" />;

  const pathAction = <button type="button" ref={pathButton} className="btn ghost small" aria-label="打开路径"
    title="打开文件路径或路径中的行号" aria-expanded={pathOpen} aria-controls={pathFormId}
    onClick={() => pathOpen ? closePath() : setPathOpen(true)}>打开路径…</button>;

  return <div className="project-files-pane">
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
        if (pathInput.trim()) startLookup({ text: pathInput, cwd });
      }}>
        <input ref={pathField} aria-label="项目文件位置" type="text" placeholder="粘贴文件路径，可带行号" value={pathInput}
          onChange={event => setPathInput(event.target.value)}
          onKeyDown={event => { if (event.key === "Enter" && !submitsOnEnter(event)) event.preventDefault(); }} />
        <button type="submit" className="btn small" disabled={!pathInput.trim()}>打开</button>
      </form>
      {lookup && <p role="status" className="small muted">正在定位文件…</p>}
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
    <div className="project-files" data-reading={showReader}>
      <div className="project-files-tree" role="region" aria-label="文件目录" tabIndex={0} ref={treeRef}>
        <ul aria-label="工作目录">
          {roots.map(root => <DirectoryBranch key={root.id} rootId={root.id} parentPath={ROOT_PATH}
            tree={tree} title={root.canonical_path} rootLabel={<CompactPath path={root.canonical_path} />}
            missing={!root.exists} />)}
        </ul>
      </div>
      <section className="project-files-preview" aria-label="文件预览" ref={previewRef} tabIndex={-1}>
        {current && selectedRoot ? <ProjectFileReader key={selected} projectId={projectId} root={selectedRoot} file={current}
          jump={jump} scrollKey={`${readingKey}.scroll.${selected}`} multipleRoots={roots.length > 1} onShowTree={showTree}
          onBack={reading.previous.length ? back : undefined}
          onPosition={(line, column, scroll) => {
            const location = { ...current, line, column };
            if (scroll) setJump({ location });
            setReading(previous => ({ ...previous, current: location }));
          }} /> : <EmptyState title="选择文件以预览" />}
      </section>
    </div>
  </div>;
}
