import { useLayoutEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import DialogActions from "../../components/DialogActions";
import Icon from "../../components/Icon";
import Notice from "../../components/Notice";
import { normalizeOrigin } from "./clients";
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
  onSelect: (id: string) => void;
  onAdd: (origin: string, name: string, code: string) => Promise<void>;
  onForget: (id: string) => Promise<void>;
  onRefresh: () => void;
};

function isLocal(workspace: Workspace) {
  return workspace.id === "local" ? !workspace.origin : !!workspace.local;
}

function originOf(input: string, discovered = false) {
  const address = input.trim();
  try {
    return normalizeOrigin(discovered && !address.includes("://") ? "https://" + address : address);
  } catch {
    return "";
  }
}

function AddWorkspace({ hosts, workspaces, onAdd, busy, onBack }: Pick<Props, "hosts" | "workspaces" | "onAdd"> & {
  busy: boolean; onBack: () => void;
}) {
  const [address, setAddress] = useState("");
  const [device, setDevice] = useState("");
  const [code, setCode] = useState("");
  const known = new Set(workspaces.map(w => w.origin));
  const origins = [...new Set(hosts.map(host => originOf(host, true)).filter(o => o && !known.has(o)))];
  const origin = originOf(address);
  const duplicate = !!origin && known.has(origin);
  const name = device.trim();
  const tooLong = Array.from(name).length > 64;
  const validCode = /^[A-F0-9]{8}$/.test(code);
  const ready = !!origin && !duplicate && !!name && !tooLong && validCode && !busy;
  function changeAddress(value: string) {
    if (originOf(value) !== origin) setCode("");
    setAddress(value);
  }

  return <form className="workspace-add" autoComplete="off" onSubmit={event => {
    event.preventDefault();
    if (ready) void onAdd(origin, name, code);
  }} onKeyDown={event => {
    if (event.key === "Enter" && (event.nativeEvent.isComposing || event.keyCode === 229)) event.preventDefault();
  }}>
    <div>
      <div className="workspace-address-label">
        <label htmlFor="workspace-address">工作区地址</label>
        {!!origins.length && <select aria-label="选择设备" disabled={busy} value=""
          onChange={event => changeAddress(event.target.value)}>
          <option value="" disabled>选择设备</option>
          {origins.map(value => <option key={value} value={value}>{value.slice(8)}</option>)}
        </select>}
      </div>
      <input id="workspace-address" type="text" inputMode="url" placeholder="https://mac.example.ts.net"
        autoCapitalize="none" autoCorrect="off" spellCheck={false} disabled={busy} data-dialog-autofocus
        value={address} aria-invalid={!!address && (!origin || duplicate)} onChange={e => changeAddress(e.target.value)} />
      {address && !origin && <span className="danger small" role="alert">请输入另一台电脑的 Tailscale HTTPS 地址，不含路径或端口。</span>}
      {duplicate && <span className="danger small" role="alert">已添加该工作区，请从列表中选择。</span>}
    </div>
    <label>设备名称
      <input type="text" placeholder="例如我的手机" maxLength={128} value={device} disabled={busy}
        aria-invalid={tooLong} onChange={e => setDevice(e.target.value)} />
      {tooLong && <span className="danger small" role="alert">设备名称最多 64 个字符。</span>}
    </label>
    <label>授权码
      <input type="text" className="workspace-code" placeholder="8 位数字或字母 A–F" autoComplete="one-time-code"
        spellCheck={false} autoCorrect="off" autoCapitalize="characters" disabled={busy} maxLength={32}
        value={code} aria-invalid={!!code && !validCode} onChange={e => setCode(e.target.value.replace(/\s/g, "").toUpperCase())} />
    </label>
    {code && !validCode
      ? <span className="danger small" role="status">授权码需要 8 位，只能包含数字和字母 A–F。</span>
      : <span className="muted small">在目标电脑生成 8 位配对码，提交后回到该电脑确认设备。</span>}
    <DialogActions>
      <button type="button" className="btn" disabled={busy} onClick={onBack}>取消</button>
      <button type="submit" className="btn primary" disabled={!ready}>{busy ? "正在连接…" : "连接工作区"}</button>
    </DialogActions>
  </form>;
}

function WorkspaceDialog({ workspaces, activeId, hosts, onSelect, onRefresh, onAdd, onForget, onClose }: Props & {
  onClose: () => void;
}) {
  const [page, setPage] = useState<"list" | "add" | Workspace>("list");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const layer = useRef<HTMLDialogElement>(null);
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
      setError(page === "add" ? "连接失败，请检查地址、设备网络和授权码后重试。" : "移除失败，请重试。");
    } finally {
      setBusy(false);
    }
  }

  const title = page === "list" ? "切换工作区" : page === "add" ? "添加工作区" : "移除工作区";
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
            title="刷新工作区" onClick={onRefresh}><Icon name="refresh" /></button>}
          <button type="button" className="btn ghost icon-button" aria-label="关闭弹窗" title="关闭"
            disabled={busy} onClick={onClose}><Icon name="close" /></button>
        </div>
      </header>
      {error && <Notice tabIndex={-1}>{error}</Notice>}
      {page === "list" ? <>
        <div className="workspace-options" role="group" aria-label="可用工作区">
          <button type="button" className="dialog-choice" aria-current={activeId === "all"}
            data-dialog-autofocus={!current || undefined} onClick={() => select("all")}>
            <Icon name="grid" /><span className="dialog-choice-text">全部工作区</span>
            {activeId === "all" && <Icon name="check" />}
          </button>
          {workspaces.map(w => {
            const local = isLocal(w);
            const selected = activeId === w.id;
            return <div className="workspace-option" key={w.id}>
              <button type="button" className="dialog-choice" aria-current={selected} data-dialog-autofocus={selected || undefined}
                onClick={() => select(w.id)}>
                <Icon name={selected ? "check" : local ? "desktop" : "database"} />
                <span className="dialog-choice-text">
                  <span className="workspace-line">
                    <span>{w.name}</span>
                    <span className="workspace-state" data-state={w.state}>{states[w.state]}</span>
                  </span>
                  {(!local || w.name !== "本机") && <span className="small muted">{local ? "本机" : w.origin}</span>}
                </span>
              </button>
              {!local && w.id !== "local" && <button type="button" className="btn ghost icon-button workspace-remove"
                aria-label={`移除 ${w.name} ${w.origin}`} title="移除工作区" onClick={() => setPage(w)}><Icon name="trash" /></button>}
            </div>;
          })}
        </div>
        <DialogActions>
          <button type="button" className="btn primary" onClick={() => setPage("add")}><Icon name="plus" />添加工作区</button>
        </DialogActions>
      </> : page === "add" ? <AddWorkspace hosts={hosts} workspaces={workspaces} busy={busy} onBack={back}
        onAdd={(origin, name, code) => submit(() => onAdd(origin, name, code))} /> : <>
        <p className="dialog-confirm-copy">从此设备移除「{page.name}」？目标工作区的数据会保留。</p>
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
  const label = [name, active?.origin, active && states[active.state]].filter(Boolean).join(" · ");
  return <>
    <button type="button" className={`btn workspace-trigger${compact ? " ghost icon-button" : ""}`}
      aria-label={`切换工作区，${label}`} title={label} aria-haspopup="dialog" aria-expanded={open}
      onClick={() => { setOpen(true); props.onRefresh(); }}>
      <Icon name={activeId === "all" ? "grid" : (active ? isLocal(active) : activeId === "local") ? "desktop" : "database"} />
      {!compact && <><span className="workspace-name">{name}</span><Icon name="chevronDown" /></>}
    </button>
    {open && createPortal(<WorkspaceDialog {...props} onClose={() => setOpen(false)} />, document.body)}
  </>;
}
