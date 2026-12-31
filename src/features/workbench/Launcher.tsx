import { useState, useRef, useLayoutEffect } from "react";
import PopupMenu, { PopupMenuItem } from "../../components/PopupMenu";
import Icon from "../../components/Icon";
import { appIcons, appNames, webAddress, type ToolApp, type Tab } from "./model";

type Props = {
  apps: ToolApp[];
  panels: Tab[];
  recent: string[];
  favorites: string[];
  folder: string;
  error: string;
  refresh: () => void;
  favorite: (id: string) => void;
  launch: (item: Partial<Tab>) => void;
  edit: (item: Partial<ToolApp>) => void;
  remove: (item: ToolApp) => void;
  revoke: (item: ToolApp) => void;
  select: (id: string) => void;
};

export default function Launcher(props: Props) {
  const anchor = useRef<HTMLButtonElement>(null);
  const field = useRef<HTMLInputElement>(null);
  const [mode, setMode] = useState<"open" | "manage" | "browser" | null>(null);
  const [query, setQuery] = useState("");
  const close = () => {
    setMode(null);
    setQuery("");
  };
  const q = query.trim().toLowerCase();
  const matches = (label: string) => label.toLowerCase().includes(q);
  const page = webAddress(query);
  const launch = (item: Partial<Tab>) => {
    close();
    props.launch(item);
  };
  const manage = mode === "manage";
  const browser = mode === "browser";
  const apps = props.apps.filter((a) => matches(a.name + " " + appNames[a.kind]));
  const index = (ids: string[], id: string) => (ids.includes(id) ? ids.indexOf(id) : Infinity);
  apps.sort(
    (a, b) =>
      index(props.favorites, a.id) - index(props.favorites, b.id) ||
      index(props.recent, a.id) - index(props.recent, b.id) ||
      a.name.localeCompare(b.name)
  );
  const navigate = () => {
    if (page) launch({ kind: "web", title: page.host, url: page.href });
  };
  useLayoutEffect(() => {
    if (!mode) return;
    const handle = requestAnimationFrame(() => field.current?.focus());
    return () => cancelAnimationFrame(handle);
  }, [mode]);
  return (
    <>
      <button
        ref={anchor}
        className="btn ghost icon-button small"
        type="button"
        title="打开工具或应用"
        aria-label="打开工具或应用"
        aria-expanded={!!mode}
        onClick={() => {
          if (mode) close();
          else {
            setMode("open");
            props.refresh();
          }
        }}
      >
        <Icon name="plus" />
      </button>
      {mode && (
        <PopupMenu
          className="wb-menu"
          anchorRef={anchor}
          onDismiss={close}
          focusOnOpen={false}
          role="dialog"
          aria-label="工具与应用"
        >
          <div className="wb-search">
            {mode === "open" ? (
              <Icon name="search" />
            ) : (
              <button
                className="btn ghost icon-button small"
                aria-label="返回工具列表"
                onClick={() => {
                  setMode("open");
                  setQuery("");
                }}
              >
                <Icon name="arrowLeft" />
              </button>
            )}
            <input
              type="text"
              ref={field}
              value={query}
              aria-label="查找工具"
              placeholder={manage ? "查找应用" : browser ? "输入网址或 localhost:端口" : "搜索工具或输入网址"}
              onChange={(e) => setQuery(e.target.value)}
              onKeyDown={(e) => {
                if (e.nativeEvent.isComposing) return;
                if (e.key === "Enter") {
                  e.preventDefault();
                  if (page && !manage) navigate();
                  else if (q)
                    e.currentTarget
                      .closest(".popup-menu")
                      ?.querySelector<HTMLButtonElement>(
                        ":scope > .popup-menu-item:not(:disabled), .wb-app-row .popup-menu-item"
                      )
                      ?.click();
                }
                if (["ArrowLeft", "ArrowRight", "Home", "End"].includes(e.key)) e.stopPropagation();
              }}
            />
          </div>
          {props.error && (
            <PopupMenuItem onClick={props.refresh}>
              <Icon name="refresh" />
              读取失败，点此重试
            </PopupMenuItem>
          )}
          {page && !manage && (
            <PopupMenuItem onClick={navigate}>
              <Icon name="globe" />
              <span>打开 {page.host}</span>
            </PopupMenuItem>
          )}
          {!page && (browser || q.includes("://")) && (
            <small>{q ? "请输入有效的 HTTP 或 HTTPS 地址，不含账号密码" : "支持 HTTP 和 HTTPS 网页"}</small>
          )}
          {mode === "open" && (
            <>
              {matches("浏览器 网页 browser web") && (
                <PopupMenuItem
                  onClick={() => {
                    setMode("browser");
                    setQuery("");
                  }}
                >
                  <Icon name="globe" />
                  浏览器
                </PopupMenuItem>
              )}
              {matches("终端 terminal shell") && (
                <PopupMenuItem
                  disabled={!props.folder}
                  title={props.folder || "当前会话没有可用的本地目录"}
                  onClick={() => launch({ kind: "terminal", title: "终端" })}
                >
                  <Icon name="terminal" />
                  独立终端
                </PopupMenuItem>
              )}
              {props.panels.filter((p) => matches(p.title)).length > 0 && <small>已打开</small>}
              {props.panels
                .filter((p) => matches(p.title))
                .map((p) => (
                  <PopupMenuItem
                    key={p.id}
                    onClick={() => {
                      close();
                      props.select(p.id);
                    }}
                  >
                    <Icon name={p.pinned ? "pin" : "splitView"} />
                    <span>{p.title}</span>
                  </PopupMenuItem>
                ))}
            </>
          )}
          {!browser && (
            <>
              {apps.length > 0 && <small>{manage ? "管理应用" : "我的应用"}</small>}
              {apps.map((a) => (
                <div className="wb-app-row" key={a.id}>
                  <PopupMenuItem
                    title={a.name}
                    onClick={() => {
                      if (manage) {
                        close();
                        props.edit(a);
                      } else launch({ kind: "app", title: a.name, app_id: a.id });
                    }}
                  >
                    <Icon name={appIcons[a.kind]} />
                    <span>{a.name}</span>
                    {manage ? (
                      <Icon name="edit" />
                    ) : (
                      props.recent.includes(a.id) && <span className="wb-recent">最近</span>
                    )}
                  </PopupMenuItem>
                  {manage ? (
                    <>
                      {a.kind !== "web" && a.trusted && (
                        <button
                          className="btn ghost icon-button small"
                          title="撤销信任"
                          aria-label="撤销信任"
                          onClick={() => {
                            close();
                            props.revoke(a);
                          }}
                        >
                          <Icon name="unlock" />
                        </button>
                      )}
                      <button
                        className="btn ghost icon-button small danger"
                        title="移除应用"
                        aria-label="移除应用"
                        onClick={() => {
                          close();
                          props.remove(a);
                        }}
                      >
                        <Icon name="trash" />
                      </button>
                    </>
                  ) : (
                    <button
                      className="btn ghost icon-button small"
                      title={props.favorites.includes(a.id) ? "取消收藏" : "收藏"}
                      aria-label={"收藏 " + a.name}
                      aria-pressed={props.favorites.includes(a.id)}
                      onClick={() => props.favorite(a.id)}
                    >
                      <Icon name="bookmark" />
                    </button>
                  )}
                </div>
              ))}
              {manage && !apps.length && <small>{q ? "没有匹配的应用" : "还没有应用"}</small>}
              <div className="wb-menu-actions">
                <PopupMenuItem
                  onClick={() => {
                    close();
                    props.edit({});
                  }}
                >
                  <Icon name="plus" />
                  添加应用
                </PopupMenuItem>
                {!manage && (
                  <PopupMenuItem
                    onClick={() => {
                      setMode("manage");
                      setQuery("");
                    }}
                  >
                    <Icon name="settings" />
                    管理应用
                  </PopupMenuItem>
                )}
              </div>
            </>
          )}
        </PopupMenu>
      )}
    </>
  );
}
