import { createContext, useContext, useId, useLayoutEffect, useRef, useState, type CSSProperties, type ReactNode } from "react";
import { createPortal } from "react-dom";
import { detailFilesKey, detailPanelPreference, drawerBreakpoint } from "./detailPreferences";
import { useViewPreference, useViewState } from "../hooks/useViewState";
import Workbench from "../features/workbench/Workbench";
import FileCitation from "../features/workbench/FileCitation";
import PanelToggle from "./PanelToggle";
import PanelResizer from "./PanelResizer";
import Icon from "./Icon";
import type { ProjectFileRoots } from "../types";
import { ProjectFilesPane, type ProjectFileOpenRequest } from "../features/projects/ProjectFilesPane";

export type FilePanelContext = { reads?: import("../features/projects/projectFileSource").ProjectFileSource; project: ProjectFileRoots; scopeKey: string; cwd?: string | null };

// Loading or denied remote files have no project or reader. Never fall back to local reads.
type FilePanel = FilePanelContext | { scopeKey: string; placeholder: ReactNode };

type FileControls = {
  context: FilePanel;
  request?: ProjectFileOpenRequest | null;
  showing: boolean;
  focused: boolean;
  onVisible: () => void;
  show: (trigger?: HTMLElement) => void;
  details: () => void;
  focus: () => void;
};

type Panel = {
  bench?: { sessionId: string; selected: string; select: (id:string) => void; expanded: boolean; expand: () => void };
  files?: FileControls;
  connectingSessionId?: string;
  kind: string;
  group: string;
  open: boolean;
  width: number;
  maxWidth: number;
  drawer: boolean;
  setAvailable: (value: number) => void;
  heading: HTMLDivElement | null;
  setHeading: (target: HTMLDivElement | null) => void;
  resize: (width: number) => void;
  id: string;
  toggle: () => void;
  show: () => void;
  close: () => void;
  hint?: string;
  button: React.RefObject<HTMLButtonElement>;
  element: React.RefObject<HTMLElement>;
};
const PanelContext = createContext<Panel | null>(null);
const SectionKindContext = createContext<string | null>(null);
const BadgeContext = createContext<HTMLElement | null>(null);
const validWidth = (value: unknown): value is number => typeof value === "number" && Number.isFinite(value) && value >= 280 && value <= 1000;
const mainMinimum = 388;

export function DetailPanelProvider({ sessionId, kind, children, hint, enabled = true, temporaryDrawer = false, forceDrawer = false, fileContext, fileRequest, connectingSessionId, onShowDetails }: {
  sessionId?: string | null;
  onShowDetails?: () => void;
  temporaryDrawer?: boolean;
  forceDrawer?: boolean;
  connectingSessionId?: string;
  kind: string; children: ReactNode; hint?: string; enabled?: boolean; fileContext?: FilePanel | null; fileRequest?: ProjectFileOpenRequest | null;
}) {
  // 同组子页共用右栏及其卡片偏好，主区卡片仍使用各自页面类型。
  const group = kind === "terminal" ? "session" : kind;
  const [splitOpen, setSplitOpen] = useViewPreference(...detailPanelPreference(group));
  const [drawerOpen, setDrawerOpen] = useState<boolean>();
  const [detailWidth, setDetailWidth] = useViewPreference(`details.${group}.panelWidth`, 360, validWidth);
  const files = fileContext;
  const scope = files?.scopeKey ?? group;
  const [showFiles, setShowFiles] = useViewState(detailFilesKey(scope), false);
  const [selected, selectTab] = useViewPreference("workbench.active." + (sessionId ?? ""), "", (v): v is string => typeof v === "string");
  const [focusScope, setFocusScope] = useState<string | null>(null);
  const [available, setAvailable] = useState(0);
  const [heading, setHeading] = useState<HTMLDivElement | null>(null);
  const showing = Boolean(files && showFiles);
  const focused = showing && focusScope === scope && !!files && "project" in files;
  // 标题、正文和拖动手柄使用同一个可见宽度。临时缩小窗口不覆盖用户偏好。
  const drawer = forceDrawer || available > 0 && available <= drawerBreakpoint;
  // A narrow overlay must not obscure the conversation or change the split-pane preference.
  const open = drawer ? drawerOpen ?? (forceDrawer || temporaryDrawer ? false : splitOpen) : splitOpen;
  const setOpen = drawer ? setDrawerOpen : setSplitOpen;
  useLayoutEffect(() => { if (!drawer) setDrawerOpen(undefined); }, [drawer]);
  const limit = group === "session" || group === "project" ? 1000 : 480;
  const maxWidth = available && !drawer ? Math.min(limit, available - mainMinimum) : limit;
  const width = Math.min(detailWidth, maxWidth);
  const origin = useRef<HTMLElement | null>(null);
  const focusOnOpen = useRef(false);
  const handled = useRef<ProjectFileOpenRequest | null>(null);
  const id = useId();
  const button = useRef<HTMLButtonElement>(null);
  const element = useRef<HTMLElement>(null);
  const inPanel = (target: Element | null) => element.current?.contains(target) || heading?.contains(target);
  useLayoutEffect(() => {
    if (!enabled || !drawer || !open) return;
    const dismiss = (event: Event) => {
      const target = event.target;
      const panel = element.current;
      if (!panel || panel.closest("[hidden]") || !(target instanceof Element)) return;
      if (panel.contains(target) || button.current?.contains(target) ||
          target.closest(".popup-menu, .modal-backdrop, [role=dialog]")) return;
      // Dismiss the entire overlay, even in the file reader. Leave the user's
      // click and focus with its destination and keep the selected file.
      focusOnOpen.current = false;
      setFocusScope(null);
      setDrawerOpen(false);
    };
    document.addEventListener("pointerdown", dismiss, true);
    document.addEventListener("click", dismiss, true);
    return () => {
      document.removeEventListener("pointerdown", dismiss, true);
      document.removeEventListener("click", dismiss, true);
    };
  }, [enabled, drawer, open]);
  const focusFilePane = () => {
    const pane = element.current;
    const preview = pane?.querySelector<HTMLElement>('.project-files:not([hidden])[data-reading="true"] .project-files-preview');
    const target = preview?.querySelector<HTMLElement>(".project-files-content") ?? preview?.querySelector<HTMLElement>(".project-files-reader")
      ?? pane?.querySelector<HTMLElement>(".project-files:not([hidden]) > .project-files-tree") ?? (heading ?? pane)?.querySelector<HTMLElement>("[data-file-focus]");
    // 切回已滚动的目录时让焦点留在切换按钮，避免目录把首行滚回视口。
    if (target?.classList.contains("project-files-tree") && target.scrollTop && inPanel(origin.current)) {
      origin.current?.focus({ preventScroll: true });
      return;
    }
    target?.focus({ preventScroll: true });
  };
  const openFiles = (trigger?: HTMLElement) => {
    if (!files) return;
    if (trigger && (!showing || !inPanel(trigger))) origin.current = trigger;
    if (showing && open) focusFilePane();
    focusOnOpen.current = !showing || !open;
    selectTab("");
    setShowFiles(true);
    if (!open) setOpen(true);
  };
  useLayoutEffect(() => {
    if (!fileRequest || !files || handled.current === fileRequest) return;
    handled.current = fileRequest;
    const terminalInput = element.current?.closest(".detail-workspace")?.querySelector<HTMLElement>(".xterm textarea");
    openFiles(terminalInput ?? (document.activeElement instanceof HTMLElement ? document.activeElement : undefined));
  }, [fileRequest, files?.scopeKey]);
  const onVisible = () => {
    if (!focusOnOpen.current) return;
    focusOnOpen.current = false;
    focusFilePane();
  };
  const restoreFocus = () => {
    const target = origin.current;
    (target?.isConnected && target !== document.body ? target : button.current)?.focus();
  };
  const details = () => {
    setFocusScope(null);
    selectTab("");
    setShowFiles(false);
    onShowDetails?.();
  };
  const close = () => {
    if (focused || focusScope === "bench:" + sessionId) {
      setFocusScope(null);
      (heading ?? element.current)?.querySelector<HTMLButtonElement>("[data-file-focus]")?.focus();
    } else if (showing) {
      details();
      restoreFocus();
    } else {
      if (inPanel(document.activeElement)) button.current?.focus();
      setOpen(false);
    }
  };
  const fileControls = files ? { context: files, request: fileRequest, showing, focused, onVisible, show: openFiles,
    details, focus: () => setFocusScope(focused ? null : scope) } : undefined;
  return <PanelContext.Provider value={enabled ? { kind, group, open, drawer, width, maxWidth, setAvailable, heading, setHeading, resize: setDetailWidth, id, button, element, close, hint,
    bench: sessionId && !sessionId.startsWith("peer:") ? {
      sessionId, selected: showing ? "" : selected,
      select: id => { setFocusScope(null); setShowFiles(false); selectTab(id); if (id) setOpen(true); },
      expanded: focusScope === "bench:" + sessionId,
      expand: () => setFocusScope(focusScope === "bench:" + sessionId ? null : "bench:" + sessionId),
    } : undefined,
    connectingSessionId, files: fileControls, show: () => setOpen(true), toggle: () => {
      if (open) {
        setFocusScope(null);
        setOpen(false);
        button.current?.focus();
      } else setOpen(true);
    } } : null}>
    {children}
  </PanelContext.Provider>;
}

export function useDetailSectionKind() {
  const sectionKind = useContext(SectionKindContext);
  const panel = useContext(PanelContext);
  return sectionKind ?? panel?.kind ?? "detail";
}

/** 提供给持续挂载的标题栏，操作仍指向当前页面的详情栏。 */
export function useDetailPanel() {
  return useContext(PanelContext);
}

/** PageHeader 自动提供统一入口，也可在专属工具栏中单独使用。 */
export function DetailPanelToggle({ panel: suppliedPanel }: { panel?: Panel | null } = {}) {
  const context = useContext(PanelContext);
  const panel = suppliedPanel === undefined ? context : suppliedPanel;
  if (!panel) return null;
  const split = panel.open && !panel.drawer;
  return <div className={`detail-panel-control${split ? " detail-panel-heading" : ""}`}
    style={{ "--detail-panel-width": `${panel.width}px` } as CSSProperties}>
    {split && <div className="detail-panel-slot" ref={panel.setHeading} />}
    <PanelToggle ref={panel.button} side="right" open={panel.open} label="详情栏"
    controls={panel.id} hint={panel.hint} onToggle={panel.toggle} /></div>;
}

type AlternatePanel = { tools: ReactNode; visible: boolean; content: ReactNode };
function DetailSidePanel({ children, alternate, label = "详情栏" }: {
  children: ReactNode; alternate?: AlternatePanel; label?: string;
}) {
  const panel = useContext(PanelContext);
  const [retained, setRetained] = useState<FilePanelContext | null>(null);
  const [pathActions, setPathActions] = useState<HTMLSpanElement | null>(null);
  const [toolSlot, setToolSlot] = useState<HTMLDivElement | null>(null);
  const [badge, setBadge] = useState<HTMLSpanElement | null>(null);
  useLayoutEffect(() => {
    if (panel?.open && panel.files?.showing) panel.files.onVisible();
  }, [panel]);
  if (!panel) throw new Error("详情栏需要 DetailPanelProvider");
  const files = panel.files;
  const bench = panel.bench;
  const activeTool = !!bench?.selected;
  const fileView = files?.showing && panel.open;
  const expanded = (fileView && files.focused) || (activeTool && bench?.expanded);
  // 资料页保留同一项目、会话的阅读器。终端连接时路由仅用于保留隐藏节点，
  // 等快照确认绑定后才会有 files，才能展示正文和提供文件操作。
  const context = files && "project" in files.context ? files.context : undefined;
  const sameScope = context && retained?.scopeKey === context.scopeKey && retained.project.project.id === context.project.project.id;
  const connecting = panel.connectingSessionId && retained?.scopeKey === `session:${panel.connectingSessionId}`;
  // 收起只改变可见性。保留已打开的树和正文，换会话或换项目时立即释放。
  const mounted = context && (fileView || sameScope) ? context : connecting ? retained : null;
  if (mounted !== retained) setRetained(mounted);
  // 分栏时把工具放进常驻标题栏。抽屉只移动工具，文件始终留在原位置。
  const target = panel.open && !panel.drawer ? panel.heading : null;
  const tab = panel.kind === "terminal" ? "协作" : "资料";
  const tools = <div className="detail-panel-tools">
    {files || bench ? <div className="settings-seg" role="group" aria-label="右栏内容">
      <button type="button" className={!fileView && !activeTool ? "on" : ""} aria-pressed={!fileView && !activeTool} onClick={files?.details ?? (() => bench?.select(""))}>{tab}{(fileView || activeTool) && <span ref={setBadge} />}</button>
      {files && <button type="button" className={fileView ? "on" : ""} aria-pressed={!!fileView} onClick={event => files.show(event.currentTarget)}>文件</button>}
    </div> : alternate?.tools ?? <span className="detail-panel-caption">{tab}</span>}
    {bench && <div className="wb-slot" ref={setToolSlot} />}
    {fileView && context && <>
      <span ref={setPathActions} />
      <button type="button" className="btn ghost small icon-button" data-file-focus aria-pressed={files.focused}
        aria-label={files.focused ? "退出专心阅读" : "专心阅读"} title={files.focused ? "退出专心阅读" : "专心阅读"} onClick={files.focus}>
        <Icon name={files.focused ? "minimize" : "maximize"} />
      </button>
    </>}
  </div>;
  return <>
    {expanded && !panel.drawer && <div className="detail-panel-placeholder" aria-hidden="true" style={{ "--detail-panel-width": `${panel.width}px` } as CSSProperties} />}
    <aside ref={panel.element} id={panel.id} className={`detail-panel${panel.drawer ? " detail-panel-drawer" : ""}${expanded ? " detail-panel-focus" : ""}`} aria-label={label} hidden={!panel.open}
    style={{ "--detail-panel-width": `${panel.width}px` } as CSSProperties}
    onKeyDown={event => {
      if (event.key === "Escape" && !event.nativeEvent.isComposing && !event.defaultPrevented && !(event.target as Element).closest('[role="dialog"]')) {
        event.stopPropagation(); panel.close();
      }
    }}>
    {!panel.drawer && <PanelResizer side="right" label="详情栏宽度" controls={panel.id} value={panel.width}
      min={280} max={panel.maxWidth} defaultValue={360} onResize={panel.resize} className="detail-panel-resizer" />}
    {target ? createPortal(tools, target) : panel.open && tools}
    {bench && <Workbench key={bench.sessionId} {...bench} slot={toolSlot} open={panel.open}
      pane={panel.element} projectId={context?.project.project.id}
      cwd={context?.cwd || context?.project.workspace_paths?.find(p => p.exists)?.canonical_path || ""} />}
    {fileView && "placeholder" in files.context &&
      <div className="detail-panel-scroll" role="status">{files.context.placeholder}</div>}
    {mounted && <div className="detail-panel-file-view" hidden={!fileView}>
      {bench && fileView && !mounted.reads && <FileCitation sessionId={bench.sessionId} pane={panel.element}/>}
      <ProjectFilesPane {...mounted} visible={!!fileView} request={files?.request} pathActions={fileView ? pathActions : null} />
    </div>}
    <BadgeContext.Provider value={badge}>
      <SectionKindContext.Provider value={panel.group}>
        <div className="detail-panel-scroll" hidden={activeTool || fileView || alternate?.visible}>{children}</div>
        {alternate && <div className="detail-panel-scroll" hidden={activeTool || fileView || !alternate.visible}>{alternate.content}</div>}
      </SectionKindContext.Provider>
    </BadgeContext.Provider>
  </aside></>;
}

/** Mirror a hidden detail section’s live status in the details tab. */
export function DetailPanelBadge({ children }: { children: ReactNode }) {
  const target = useContext(BadgeContext);
  return target ? createPortal(children, target) : null;
}

type SideContent = { panel: Panel; content: ReactNode; label?: string; alternate?: AlternatePanel };
const WorkspaceContext = createContext<React.Dispatch<React.SetStateAction<SideContent | null>> | null>(null);

function DetailWorkspace({ children, side }: { children: ReactNode; side: SideContent | null }) {
  const workspace = useRef<HTMLDivElement>(null);
  const setAvailable = side?.panel.setAvailable;
  useLayoutEffect(() => {
    const node = workspace.current;
    if (!node || !setAvailable) return;
    const measure = () => { if (node.clientWidth) setAvailable(node.clientWidth); };
    measure();
    if (typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(measure);
    observer.observe(node);
    return () => observer.disconnect();
  }, [setAvailable]);
  return <div className="detail-workspace" ref={workspace}>
    {children}
    {side && <PanelContext.Provider value={side.panel}>
      <DetailSidePanel label={side.label} alternate={side.alternate}>{side.content}</DetailSidePanel>
    </PanelContext.Provider>}
  </div>;
}

/** 会话子页只替换主区和资料内容，右栏、文件树和阅读器由同一个工作区持有。 */
export function DetailWorkspaceHost({ children }: { children: ReactNode }) {
  const [side, setSide] = useState<SideContent | null>(null);
  return <WorkspaceContext.Provider value={setSide}>
    <DetailWorkspace side={side}>
      <div className="session-page-main">{children}</div>
    </DetailWorkspace>
  </WorkspaceContext.Provider>;
}

export function DetailLayout({ children, panel, alternate, mainClassName = "", label }: {
  alternate?: AlternatePanel;
  children: ReactNode;
  panel: ReactNode;
  mainClassName?: string;
  label?: string;
}) {
  const publish = useContext(WorkspaceContext);
  const controls = useDetailPanel();
  useLayoutEffect(() => {
    if (!publish || !controls) return;
    const side = { panel: controls, content: panel, label, alternate };
    publish(side);
    return () => publish(current => current === side ? null : current);
  }, [publish, controls, panel, label, alternate]);
  if (!controls) throw new Error("详情栏需要 DetailPanelProvider");
  const main = <div className={`detail-main ${mainClassName}`}>{children}</div>;
  return publish ? main : <DetailWorkspace side={{ panel: controls, content: panel, label, alternate }}>{main}</DetailWorkspace>;
}
