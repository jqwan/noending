import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { createPortal } from "react-dom";
import { useEffect, useLayoutEffect, useRef, useState, type RefObject } from "react";
import { ActionDialog } from "../../components/ActionDialog";
import PopupMenu, { PopupMenuItem } from "../../components/PopupMenu";
import DialogActions from "../../components/DialogActions";
import Icon from "../../components/Icon";
import Notice from "../../components/Notice";
import { showToast } from "../../components/Toast";
import { useViewPreference } from "../../hooks/useViewState";
import AppEditor from "./AppEditor";
import Launcher from "./Launcher";
import { forgetPage } from "./WebFrame";
import Surface from "./Surface";
import { appIcons, stringList, useWorkspace, webAddress, type Command, type Tab, type ToolApp } from "./model";
import "./workbench.css";

type Props = {
  sessionId: string;
  slot: HTMLElement | null;
  pane: RefObject<HTMLElement>;
  open: boolean;
  projectId?: string;
  cwd: string;
  selected: string;
  select: (id: string) => void;
  expanded: boolean;
  expand: () => void;
};

type Confirmation = { title: string; text: string; label: string; command: Command | (() => Promise<void>) };
const windowFor = (sessionId: string, panelId: string, open: boolean) =>
  invoke<boolean>("panel_window", { sessionId, panelId, open });

function useVisible(pane: RefObject<HTMLElement>, open: boolean) {
  const [shown, setShown] = useState(false);
  useEffect(() => {
    const node = pane.current;
    if (!open || !node) return;
    const sync = () => setShown(!node.closest("[hidden]"));
    sync();
    const observer = new MutationObserver(sync);
    for (let el: HTMLElement | null = node; el; el = el.parentElement)
      observer.observe(el, { attributes: true, attributeFilter: ["hidden"] });
    return () => observer.disconnect();
  }, [pane, open]);
  return open && shown;
}

export default function Workbench({
  sessionId,
  slot,
  pane,
  open,
  projectId,
  cwd,
  selected,
  select,
  expanded,
  expand,
}: Props) {
  const visible = useVisible(pane, open);
  const { state, error, refresh, write } = useWorkspace(sessionId, visible);
  const [favorites, favorite] = useViewPreference<string[]>("workbench.favorites", [], stringList);
  const [recent, remember] = useViewPreference<string[]>("workbench.recent", [], stringList);
  const [editor, edit] = useState<Partial<ToolApp>>();
  const [confirm, ask] = useState<Confirmation>();
  const loaded = useRef<string[]>([]);
  const [visited, visit] = useState<string[]>([]);
  const [detached, detach] = useState<string[]>([]);
  const more = useRef<HTMLButtonElement>(null);
  const [options, setOptions] = useState(false);
  const strip = useRef<HTMLDivElement>(null);
  const apps = (state?.apps ?? []).filter((a) => !a.project_id || a.project_id === projectId);
  const tabs = [...(state?.panels ?? [])].sort((a, b) => Number(!!b.pinned) - Number(!!a.pinned));
  const current = tabs.find((t) => t.id === selected);
  const latest = useRef(select);
  latest.current = select;
  useLayoutEffect(() => {
    if (state) {
      for (const id of loaded.current) if (!state.panels.some((p) => p.id === id)) forgetPage(sessionId + ":" + id);
      loaded.current = state.panels.map((t) => t.id);
    }
    if (!visible) setOptions(false);
    if (state && selected && !current) latest.current("");
    if (visible && current) {
      visit((old) => (old.includes(current.id) ? old : [...old, current.id]));
      strip.current
        ?.querySelector<HTMLElement>(".wb-active")
        ?.scrollIntoView?.({ block: "nearest", inline: "nearest" });
    }
  }, [current, selected, visible, state, slot, sessionId]);
  useEffect(() => {
    if (!open || !current) return;
    let alive = true;
    const onReturn = listen<string>("panel-return", (event) => {
      if (alive) detach((old) => old.filter((id) => id !== event.payload));
    }).catch(() => undefined);
    void windowFor(sessionId, current.id, false)
      .then((exists) => {
        if (alive)
          detach((old) =>
            exists ? (old.includes(current.id) ? old : [...old, current.id]) : old.filter((id) => id !== current.id)
          );
      })
      .catch(() => {});
    return () => {
      alive = false;
      void onReturn.then((stop) => stop?.());
    };
  }, [open, sessionId, current?.id, pane]);
  async function launch(panel: Partial<Tab>) {
    try {
      const snapshot = await write({ op: "panel_open", panel });
      const id = snapshot.id ?? snapshot.panels[snapshot.panels.length - 1]?.id;
      if (panel.app_id) remember((old) => [panel.app_id!, ...old.filter((x) => x !== panel.app_id)].slice(0, 5));
      if (id) latest.current(id);
    } catch (e) {
      showToast(String(e));
    }
  }
  useEffect(() => {
    function onOpen(event: Event) {
      const detail = (event as CustomEvent).detail;
      if (detail?.sessionId !== sessionId || pane.current?.parentElement?.closest("[hidden]")) return;
      const page = webAddress(detail.url);
      if (page) void launch({ kind: "web", url: page.href, title: page.host });
    }
    window.addEventListener("ne-panel-open", onOpen);
    return () => window.removeEventListener("ne-panel-open", onOpen);
  });
  const act = (command: Command) => void write(command).catch((e) => showToast(String(e)));
  function close(tab: Tab) {
    if (detached.includes(tab.id)) {
      showToast("请先关闭独立窗口");
      return;
    }
    const command: Command = { op: "panel_close", id: tab.id };
    if (visited.includes(tab.id)) {
      ask({
        title: "关闭「" + tab.title + "」？",
        text: tab.kind === "terminal" ? "终端进程将结束，请确认没有未完成的工作。" : "请先保存页面中尚未提交的内容。",
        label: "关闭标签",
        command,
      });
    } else act(command);
  }
  async function pop(id: string) {
    try {
      if (await windowFor(sessionId, id, true)) {
        detach((old) => (old.includes(id) ? old : [...old, id]));
        window.setTimeout(() => forgetPage(sessionId + ":" + id), 0);
      }
    } catch (e) {
      showToast(String(e));
    }
  }
  return (
    <>
      {slot &&
        createPortal(
          <>
            <div className="wb-tabs" data-multiple={tabs.length > 1 || undefined} ref={strip}>
              {tabs.map((tab) => {
                const app = apps.find((a) => a.id === tab.app_id);
                const title = app?.name || tab.title;
                const active = tab.id === selected;
                return (
                  <div
                    key={tab.id}
                    className={"wb-tab" + (active ? " wb-active" : "")}
                    draggable
                    onDragStart={(e) => {
                      e.dataTransfer.setData("application/x-ne-tab", tab.id);
                    }}
                    onDragOver={(e) => {
                      if (e.dataTransfer.types.includes("application/x-ne-tab")) e.preventDefault();
                    }}
                    onDrop={(e) => {
                      e.preventDefault();
                      const id = e.dataTransfer.getData("application/x-ne-tab");
                      const src = tabs.find((t) => t.id === id);
                      if (src && id !== tab.id && !!src.pinned === !!tab.pinned)
                        act({
                          op: "panel_update",
                          panel: { id, order: state?.panels.findIndex((t) => t.id === tab.id) },
                        });
                    }}
                  >
                    <button
                      type="button"
                      className="wb-label"
                      aria-label={title}
                      aria-pressed={active}
                      title={title}
                      onClick={() => select(tab.id)}
                    >
                      <Icon
                        name={
                          tab.pinned ? "pin" : app ? appIcons[app.kind] : tab.kind === "terminal" ? "terminal" : "globe"
                        }
                      />
                      <span>{title}</span>
                    </button>
                    {!tab.pinned && (
                      <button
                        type="button"
                        title="关闭标签"
                        aria-label={"关闭 " + title}
                        className="wb-x"
                        onClick={() => close(tab)}
                      >
                        <Icon name="close" />
                      </button>
                    )}
                  </div>
                );
              })}
            </div>
            <Launcher
              panels={tabs}
              apps={apps}
              error={error}
              refresh={refresh}
              favorite={(id) => favorite((old) => (old.includes(id) ? old.filter((x) => x !== id) : [id, ...old]))}
              recent={recent}
              favorites={favorites}
              select={select}
              folder={cwd}
              launch={launch}
              edit={edit}
              remove={(app) =>
                ask({
                  title: "移除「" + app.name + "」？",
                  text: "所有会话中使用此应用的标签会关闭。请先保存内容。不会删除源文件。",
                  label: "移除",
                  command: { op: "app_remove", id: app.id, revision: state?.revision },
                })
              }
              revoke={(app) =>
                ask({
                  title: "撤销「" + app.name + "」的信任？",
                  text: "将停止已托管的应用，下次打开需重新确认。",
                  label: "撤销信任",
                  command: { op: "app_trust", id: app.id, revision: state?.revision, trusted: false },
                })
              }
            />
            {current && (
              <>
                <button
                  type="button"
                  className="btn ghost small icon-button"
                  title="标签操作"
                  aria-label="标签操作"
                  ref={more}
                  aria-expanded={options}
                  onClick={() => setOptions(!options)}
                >
                  <Icon name="more" />
                </button>
                {options && (
                  <PopupMenu onDismiss={() => setOptions(false)} anchorRef={more}>
                    <PopupMenuItem
                      onClick={() => {
                        setOptions(false);
                        act({ op: "panel_update", panel: { id: current.id, pinned: !current.pinned } });
                      }}
                    >
                      <Icon name="pin" />
                      {current.pinned ? "取消固定" : "固定标签"}
                    </PopupMenuItem>
                    <PopupMenuItem
                      onClick={() => {
                        setOptions(false);
                        if (current.kind === "terminal" || detached.includes(current.id)) void pop(current.id);
                        else
                          ask({
                            title: "在独立窗口打开？",
                            text: "页面会重新加载，请先保存未提交的内容。",
                            label: "打开",
                            command: () => pop(current.id),
                          });
                      }}
                    >
                      <Icon name="splitView" />
                      在独立窗口打开
                    </PopupMenuItem>
                    <PopupMenuItem
                      onClick={() => {
                        setOptions(false);
                        close(current);
                      }}
                    >
                      <Icon name="close" />
                      关闭标签
                    </PopupMenuItem>
                  </PopupMenu>
                )}
              </>
            )}
            {current && (
              <button
                type="button"
                className="btn ghost small icon-button"
                data-file-focus
                aria-pressed={expanded}
                onClick={expand}
                title={expanded ? "还原" : "放大查看"}
                aria-label={expanded ? "还原" : "放大查看"}
              >
                <Icon name={expanded ? "minimize" : "maximize"} />
              </button>
            )}
          </>,
          slot
        )}
      {selected &&
        !current &&
        (error ? (
          <Notice>
            {error}{" "}
            <button className="btn small" onClick={refresh}>
              重试
            </button>
          </Notice>
        ) : (
          <div className="detail-empty">读取标签…</div>
        ))}
      {tabs
        .filter((t) => visited.includes(t.id) && !detached.includes(t.id))
        .map((tab) => (
          <div key={tab.id} className="wb-body" hidden={tab.id !== selected}>
            <Surface
              tab={tab}
              active={visible && tab.id === selected}
              revision={state!.revision}
              sessionId={sessionId}
              cwd={cwd}
              app={apps.find((a) => a.id === tab.app_id)}
              write={write}
              edit={edit}
            />
          </div>
        ))}
      {current && detached.includes(current.id) && (
        <div className="detail-empty">
          <button className="btn" onClick={() => void pop(current.id)}>
            前往独立窗口
          </button>
        </div>
      )}
      {editor && <AppEditor initial={editor} projectId={projectId} write={write} close={() => edit(undefined)} />}
      {confirm &&
        createPortal(
          <ActionDialog title={confirm.title} onClose={() => ask(undefined)}>
            {({ busy, onCancel, run }) => (
              <>
                <p>{confirm.text}</p>
                <DialogActions>
                  <button className="btn" disabled={busy} onClick={onCancel}>
                    取消
                  </button>
                  <button
                    className={typeof confirm.command === "function" ? "btn primary" : "btn danger"}
                    disabled={busy}
                    onClick={() =>
                      run(async () => {
                        if (typeof confirm.command === "function") await confirm.command();
                        else await write(confirm.command);
                      })
                    }
                  >
                    {confirm.label}
                  </button>
                </DialogActions>
              </>
            )}
          </ActionDialog>,
          document.body
        )}
    </>
  );
}
