import { useLayoutEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import DialogActions from "../../components/DialogActions";
import Icon from "../../components/Icon";
import Notice from "../../components/Notice";
import "./WorkspaceSwitcher.css";

const states = {
  online: "在线", offline: "离线", pending: "等待确认", unauthorized: "未授权", checking: "检查中",
};

type Workspace = { id: string; name: string; origin: string; state: keyof typeof states; local?: boolean };
type Props = {
  workspaces: Workspace[];
  activeId: string;
  hosts: string[];
  compact?: boolean;
  manage?: boolean;
  onSelect: (id: string) => void;
  searching?: boolean;
  discoveryError?: boolean;
  onAdd: (origin: string) => void;
  onForget: (id: string) => Promise<void>;
  onRefresh: () => void;
};

function isLocal(workspace: Workspace) {
  return workspace.id === "local" ? !workspace.origin : !!workspace.local;
}

function WorkspaceDialog({ manage, workspaces, activeId, hosts, searching, discoveryError, onSelect, onRefresh, onAdd, onForget, onClose }: Props & {
  onClose: () => void;
}) {
  const [page, setPage] = useState<"list" | Workspace>("list");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const layer = useRef<HTMLDialogElement>(null);
  const discovered = hosts.filter(host => !workspaces.some(w => w.origin === host));
  const current = workspaces.find(w => w.id === activeId);

  // 与移动端一致，使用原生模态层，避免引入桌面 IPC 依赖。
  useLayoutEffect(() => {
    const dialog = layer.current!;
    const previous = document.activeElement;
    if (dialog.showModal) dialog.showModal();
    else dialog.open = true;
    return () => {
      dialog.close?.();
      if (previous instanceof HTMLElement && previous.isConnected) previous.focus();
    };
  }, []);

  useLayoutEffect(() => {
    layer.current?.querySelector<HTMLElement>("[data-dialog-autofocus]")?.focus();
  }, [page]);

  useLayoutEffect(() => {
    if (error) layer.current?.querySelector<HTMLElement>('[role="alert"]')?.focus();
  }, [error]);

  // Portal 不继承手机外壳的可视高度。软键盘弹出或视口平移时保持表单可滚动。
  useLayoutEffect(() => {
    const viewport = window.visualViewport;
    if (!viewport) return;
    function update() {
      if (!viewport || !layer.current) return;
      layer.current.style.setProperty("--switcher-height", viewport.scale === 1 ? viewport.height + "px" : "100dvh");
      layer.current.style.setProperty("--switcher-top", viewport.scale === 1 ? viewport.offsetTop + "px" : "0px");
    }
    function resize() {
      update();
      layer.current?.querySelector("input:focus")?.scrollIntoView?.({ block: "center" });
    }
    update();
    viewport.addEventListener("resize", resize);
    viewport.addEventListener("scroll", update);
    return () => {
      viewport.removeEventListener("resize", resize);
      viewport.removeEventListener("scroll", update);
    };
  }, []);

  function back() { setError(""); setPage("list"); }
  function select(id: string) { onSelect(id); onClose(); }
  async function submit(action: () => Promise<void>) {
    if (busy) return;
    setBusy(true);
    setError("");
    try {
      await action();
      back();
    } catch {
      // 接入层的异常可能包含请求信息，不直接回显。
      setError("移除失败，请重试。");
    } finally {
      setBusy(false);
    }
  }

  const title = page === "list" ? manage ? "互联工作区" : "切换工作区" : "移除工作区";
  function dismiss() {
    if (busy) return;
    if (page === "list") onClose();
    else back();
  }
  return <dialog className="workspace-layer modal-backdrop" ref={layer} aria-label={title} aria-modal="true"
    onCancel={event => { event.preventDefault(); dismiss(); }}
    onMouseDown={event => { if (event.target === event.currentTarget) dismiss(); }}
    onKeyDown={event => {
      if (event.key !== "Escape") return;
      event.stopPropagation();
      event.preventDefault();
      if (!event.nativeEvent.isComposing && event.keyCode !== 229) dismiss();
    }}>
    <div className="modal">
      <header className="modal-header">
        <h2>{title}</h2>
        <div className="modal-header-actions">
          {page === "list" && <button type="button" className="btn ghost icon-button" aria-label="刷新工作区"
            title="刷新工作区" aria-busy={searching} onClick={onRefresh}><Icon name="refresh" /></button>}
          <button type="button" className="btn ghost icon-button" aria-label="关闭弹窗" title="关闭"
            disabled={busy} onClick={onClose}><Icon name="close" /></button>
        </div>
      </header>
      {error && <Notice tabIndex={-1}>{error}</Notice>}
      {page === "list" ? <>
        <div className="workspace-options" role="group" aria-label="可用工作区">
          {!manage && <button type="button" className="dialog-choice" aria-current={activeId === "all"}
            data-dialog-autofocus={!current || undefined} onClick={() => select("all")}>
            <Icon name="grid" /><span className="dialog-choice-text">全部工作区</span>
            {activeId === "all" && <Icon name="check" />}
          </button>}
          {workspaces.map(w => {
            const local = isLocal(w);
            const selected = activeId === w.id;
            return <div className="workspace-option" data-current={selected} key={w.id}>
              <button type="button" className="dialog-choice" aria-current={selected} data-dialog-autofocus={selected || (manage && w === workspaces[0]) || undefined}
                onClick={() => select(w.id)}>
                <Icon name={selected ? "check" : "desktop"} />
                <span className="dialog-choice-text">
                  <span className="truncate" title={w.name}>{w.name}</span>
                  {(!local || w.name !== "本机") && <span className="small muted">{local ? "本机" : w.origin}</span>}
                </span>
                <span className="workspace-state" data-state={w.state}>{states[w.state]}</span>
              </button>
              {!local && w.id !== "local" && <button type="button" className="btn ghost icon-button workspace-remove"
                aria-label={`移除 ${w.name} ${w.origin}`} title={manage ? "移除工作区" : "移除快捷入口"} onClick={() => setPage(w)}><Icon name="close" /></button>}
            </div>;
          })}
        </div>
        <div className="workspace-options" role="group" aria-label="发现的工作区">
          <span className="small muted" role="status">{discovered.length ? "发现的工作区" :
            searching ? "正在查找工作区…" : discoveryError ? "无法查找工作区，请检查 Tailscale 连接" : "暂无其他在线工作区"}</span>
          {discovered.map(host => <button type="button" key={host} className="dialog-choice"
            onClick={() => { onAdd(host); onClose(); }}>
            <Icon name="desktop" /><span className="dialog-choice-text">
              <span>{new URL(host).hostname.split(".")[0]}</span>
              <span className="small muted">{host}</span>
            </span><Icon name="chevronRight" />
          </button>)}
        </div>
      </> : <>
        <p className="dialog-confirm-copy">从此设备移除「{page.name}」？{manage ? "从本机列表隐藏该工作区，不删除对端数据。" : "仅移除快捷入口，仍可重新发现。"}</p>
        <p className="dialog-confirm-copy mono">{page.origin}</p>
        <DialogActions>
          <button type="button" className="btn" disabled={busy} data-dialog-autofocus onClick={back}>取消</button>
          <button type="button" className="btn danger" disabled={busy} onClick={() => void submit(() => onForget(page.id))}>
            {busy ? "正在移除…" : "确认移除"}
          </button>
        </DialogActions>
      </>}
    </div>
  </dialog>;
}

export default function WorkspaceSwitcher(props: Props) {
  const [open, setOpen] = useState(false);
  const { activeId, workspaces, compact } = props;
  const active = workspaces.find(w => w.id === activeId);
  const name = activeId === "all" ? "全部工作区" : active?.name ?? (activeId === "local" ? "本机" : "选择工作区");
  const label = props.manage ? "互联工作区" : [name, active?.origin, active && states[active.state]].filter(Boolean).join(" · ");
  return <>
    <button type="button" className={`btn ghost workspace-trigger${compact ? " icon-button" : ""}`}
      aria-label={props.manage ? label : `切换工作区，${label}`} title={label} aria-haspopup="dialog" aria-expanded={open}
      onClick={() => { setOpen(true); props.onRefresh(); }}>
      <Icon name={activeId === "all" ? "grid" : "desktop"} />
      {!compact && <><span className="workspace-name">{name}</span><Icon name="chevronDown" /></>}
    </button>
    {open && createPortal(<WorkspaceDialog {...props} onClose={() => setOpen(false)} />, document.body)}
  </>;
}
