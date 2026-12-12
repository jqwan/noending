import { createContext, useContext, useId, useLayoutEffect, useRef, useState, type CSSProperties, type ReactNode } from "react";
import { createPortal } from "react-dom";
import { booleanPreference, useViewPreference, useViewState } from "../hooks/useViewState";
import PanelToggle from "./PanelToggle";
import PanelResizer from "./PanelResizer";
import Icon from "./Icon";
import type { ProjectFileRoots } from "../types";
import { ProjectFilesPane, type ProjectFileOpenRequest } from "../features/projects/ProjectFilesPane";

export type FilePanelContext = { project: ProjectFileRoots; scopeKey: string; cwd?: string | null };

type FileControls = {
  context: FilePanelContext;
  request?: ProjectFileOpenRequest | null;
  showing: boolean;
  temporary: boolean;
  focused: boolean;
  show: (trigger?: HTMLElement) => void;
  details: () => void;
  dismiss: () => void;
  pin: () => void;
  focus: () => void;
};

type Panel = {
  files?: FileControls;
  docked: boolean;
  kind: string;
  group: string;
  open: boolean;
  width: number;
  resize: (width: number) => void;
  id: string;
  toggle: () => void;
  close: () => void;
  hint?: string;
  button: React.RefObject<HTMLButtonElement>;
  element: React.RefObject<HTMLElement>;
};
const PanelContext = createContext<Panel | null>(null);
const SectionKindContext = createContext<string | null>(null);
const BadgeContext = createContext<HTMLElement | null>(null);
const FooterContext = createContext<HTMLElement | null>(null);
const validFileWidth = (value: unknown): value is number => typeof value === "number" && Number.isFinite(value) && value >= 280 && value <= 1000;
const validWidth = (value: unknown): value is number => typeof value === "number" && Number.isFinite(value) && value >= 280 && value <= 480;

export function DetailPanelProvider({ kind, children, hint, enabled = true, fileContext, fileRequest }: {
  kind: string; children: ReactNode; hint?: string; enabled?: boolean; fileContext?: FilePanelContext | null; fileRequest?: ProjectFileOpenRequest | null;
}) {
  // 同组子页共用右栏及其卡片偏好，主区卡片仍使用各自页面类型。
  const group = kind === "collaboration" ? "task" : kind === "terminal" ? "session" : kind;
  const [open, setOpen] = useViewPreference(`details.${group}.panel`, !(window.matchMedia?.("(max-width: 900px)").matches ?? false), booleanPreference);
  const [detailWidth, setDetailWidth] = useViewPreference(`details.${group}.panelWidth`, 360, validWidth);
  const files = fileContext;
  const scope = files?.scopeKey ?? group;
  const [showFiles, setShowFiles] = useViewState(`details.${scope}.files`, false);
  const [overlayOpen, setOverlayOpen] = useViewState(`details.${scope}.fileOverlay`, false);
  const [focusScope, setFocusScope] = useState<string | null>(null);
  const [fileWidth, setFileWidth] = useViewPreference(`details.${group}.fileWidth`, detailWidth, validFileWidth);
  const showing = Boolean(files && showFiles);
  const temporary = showing && !open && overlayOpen;
  const focused = showing && focusScope === scope;
  const [usingFileWidth, setUsingFileWidth] = useViewState(`details.${scope}.resizedFiles`, false);
  const width = showing && usingFileWidth ? fileWidth : detailWidth;
  const origin = useRef<HTMLElement | null>(null);
  const focusOnOpen = useRef(false);
  const handled = useRef<ProjectFileOpenRequest | null>(null);
  const id = useId();
  const button = useRef<HTMLButtonElement>(null);
  const element = useRef<HTMLElement>(null);
  const focusFilePane = () => {
    const pane = element.current;
    const preview = pane?.querySelector<HTMLElement>('.project-files[data-reading="true"] .project-files-preview');
    const target = preview?.querySelector<HTMLElement>(".project-files-content") ?? preview?.querySelector<HTMLElement>(".project-files-reader")
      ?? pane?.querySelector<HTMLElement>(".project-files-tree") ?? pane?.querySelector<HTMLElement>("[data-file-focus]");
    target?.focus({ preventScroll: true });
  };
  const openFiles = (trigger?: HTMLElement) => {
    if (!files) return;
    if (trigger && (!showing || !element.current?.contains(trigger))) origin.current = trigger;
    if (showing && (open || temporary)) {
      focusFilePane();
    } else {
      // A link must leave the running terminal at its current width.
      if (open) setUsingFileWidth(false);
    }
    focusOnOpen.current = !showing || (!open && !temporary);
    setShowFiles(true);
    if (!open) setOverlayOpen(true);
  };
  useLayoutEffect(() => {
    if (!fileRequest || !files || handled.current === fileRequest) return;
    handled.current = fileRequest;
    const terminalInput = element.current?.closest(".detail-workspace")?.querySelector<HTMLElement>(".xterm textarea");
    openFiles(terminalInput ?? (document.activeElement instanceof HTMLElement ? document.activeElement : undefined));
  }, [fileRequest, files?.scopeKey]);
  useLayoutEffect(() => {
    if (!showing || !focusOnOpen.current || (!open && !temporary)) return;
    focusOnOpen.current = false;
    focusFilePane();
  }, [showing, open, temporary, fileRequest]);
  const restoreFocus = () => {
    const target = origin.current;
    (target?.isConnected && target !== document.body ? target : button.current)?.focus();
  };
  const details = () => {
    setFocusScope(null);
    setOverlayOpen(false);
    setShowFiles(false);
  };
  const dismissFiles = () => {
    details();
    restoreFocus();
  };
  const close = () => {
    if (focused) {
      setFocusScope(null);
      element.current?.querySelector<HTMLButtonElement>("[data-file-focus]")?.focus();
    } else if (showing) {
      dismissFiles();
    } else {
      if (element.current?.contains(document.activeElement)) button.current?.focus();
      setOpen(false);
    }
  };
  const pin = () => {
    setOpen(true);
    setOverlayOpen(false);
  };
  const resize = (next: number) => {
    if (showing) {
      setUsingFileWidth(true);
      setFileWidth(next);
      pin();
    } else setDetailWidth(next);
  };
  const fileControls = files ? { context: files, request: fileRequest, showing, temporary, focused, show: openFiles,
    details: () => { details(); setOpen(true); }, dismiss: dismissFiles, pin, focus: () => setFocusScope(focused ? null : scope) } : undefined;
  const visible = open || temporary;
  return <PanelContext.Provider value={enabled ? { kind, group, open: visible, docked: open, width, resize, id, button, element, close, hint,
    files: fileControls, toggle: () => {
      if (visible) {
        details();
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
  const files = panel.files;
  return <div className="detail-panel-control page-head-group">{files && <button type="button" className="btn ghost icon-button" aria-label="浏览文件" title="浏览项目文件"
    aria-pressed={files.showing && panel.open} aria-controls={panel.id}
    onClick={event => files.show(event.currentTarget)}><Icon name="folderOpen" /></button>}
    <PanelToggle ref={panel.button} side="right" open={panel.open} label="详情栏"
    controls={panel.id} hint={panel.hint} onToggle={panel.toggle} /></div>;
}

function DetailSidePanel({ children, label = "详情栏" }: { children: ReactNode; label?: string }) {
  const panel = useContext(PanelContext);
  const [pathActions, setPathActions] = useState<HTMLSpanElement | null>(null);
  const [badge, setBadge] = useState<HTMLSpanElement | null>(null);
  const [footer, setFooter] = useState<HTMLDivElement | null>(null);
  if (!panel) throw new Error("详情栏需要 DetailPanelProvider");
  const files = panel.files;
  const fileView = files?.showing && panel.open;
  const overlay = fileView && (files.temporary || files.focused);
  return <>
    {fileView && files.focused && panel.docked && <div className="detail-panel-placeholder" aria-hidden="true" style={{ "--detail-panel-width": `${panel.width}px` } as CSSProperties} />}
    <aside ref={panel.element} id={panel.id} className={`detail-panel${fileView ? " detail-panel-files" : ""}${overlay ? " detail-panel-overlay" : ""}${fileView && files.focused ? " detail-panel-focus" : ""}`} aria-label={label} hidden={!panel.open}
    style={{ "--detail-panel-width": `${panel.width}px` } as CSSProperties}
    onKeyDown={event => {
      if (event.key === "Escape" && !event.nativeEvent.isComposing && !event.defaultPrevented && !(event.target as Element).closest('[role="dialog"]')) {
        event.stopPropagation(); panel.close();
      }
    }}>
    <PanelResizer side="right" label="详情栏宽度" controls={panel.id} value={panel.width}
      min={280} max={fileView ? 1000 : 480} defaultValue={360} onResize={panel.resize} className="detail-panel-resizer" />
    {files && <div className="detail-panel-tools">
      <div className="settings-seg" role="group" aria-label="右栏内容">
        <button type="button" className={!fileView ? "on" : ""} aria-pressed={!fileView} onClick={files.details}>详情{fileView && <span ref={setBadge} />}</button>
        <button type="button" className={fileView ? "on" : ""} aria-pressed={!!fileView} onClick={event => files.show(event.currentTarget)}>文件</button>
      </div>
      {fileView && <>
        <span ref={setPathActions} />
        {files.temporary && !files.focused && <button type="button" aria-label="固定" className="btn ghost small icon-button detail-file-pin" onClick={files.pin} title="固定文件栏，与主区并看"><Icon name="pin" /></button>}
        <button type="button" className="btn ghost small icon-button" data-file-focus aria-pressed={files.focused}
          aria-label={files.focused ? "退出专心阅读" : "专心阅读"} title={files.focused ? "退出专心阅读" : "专心阅读"} onClick={files.focus}>
          <Icon name={files.focused ? "minimize" : "maximize"} />
        </button>
        <button type="button" aria-label="关闭文件预览" title="关闭文件预览" className="btn ghost small icon-button" onClick={files.dismiss}><Icon name="close" /></button>
      </>}
    </div>}
    {fileView && <ProjectFilesPane key={files.context.scopeKey} {...files.context} request={files.request} pathActions={pathActions} />}
    <BadgeContext.Provider value={badge}><FooterContext.Provider value={footer}>
      <div className="detail-panel-scroll" hidden={fileView}><SectionKindContext.Provider value={panel.group}>{children}</SectionKindContext.Provider></div>
      <div className="detail-panel-footer" hidden={fileView} ref={setFooter} />
    </FooterContext.Provider></BadgeContext.Provider>
  </aside></>;
}

/** Mirror a hidden detail section’s live status in the details tab. */
export function DetailPanelBadge({ children }: { children: ReactNode }) {
  const target = useContext(BadgeContext);
  return target ? createPortal(children, target) : null;
}

/** 保持表单状态由业务组件拥有，只把输入区显示在详情栏底部。 */
export function DetailPanelFooter({ children }: { children: ReactNode }) {
  const target = useContext(FooterContext);
  return target ? createPortal(children, target) : <>{children}</>;
}

export function DetailLayout({ children, panel, mainClassName = "", label }: {
  children: ReactNode;
  panel: ReactNode;
  mainClassName?: string;
  label?: string;
}) {
  return <div className="detail-workspace">
    <div className={`detail-main ${mainClassName}`}>{children}</div>
    <DetailSidePanel label={label}>{panel}</DetailSidePanel>
  </div>;
}
