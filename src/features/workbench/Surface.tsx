import { invoke } from "@tauri-apps/api/core";
import { lazy, Suspense, useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import Icon from "../../components/Icon";
import { openRemoteUrl } from "../../components/common";
import Notice from "../../components/Notice";
import { useViewPreference } from "../../hooks/useViewState";
import { runtime, webAddress, type ToolApp, type Tab, type Write } from "./model";
import { setPanelContext, citePanelSelection } from "./references";
import WebFrame from "./WebFrame";
import McpPanel from "./McpPanel";

const Terminal = lazy(() => import("./PanelTerminal"));
type Props = {
  tab: Tab;
  app?: ToolApp;
  active: boolean;
  sessionId: string;
  detached?: boolean;
  revision: number;
  write: Write;
  cwd: string;
  edit?: (app: Partial<ToolApp>) => void;
};

function Trust({ app, revision, write, edit }: Pick<Props, "write" | "revision" | "edit"> & { app: ToolApp }) {
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  return (
    <div className="wb-trust">
      <Icon name="shield" />
      <h3>信任并打开「{app.name}」？</h3>
      <p>
        {app.kind === "static"
          ? "将通过本机服务提供此目录的文件，请确认其中没有私密内容。"
          : "将以你的本机权限运行以下程序。请先核对目录、代码来源和完整参数。"}
      </p>
      <code>{app.directory}</code>
      {app.start && <code>{JSON.stringify(app.start)}</code>}
      {app.url && <code>{app.url}</code>}
      {error && <Notice>{error}</Notice>}
      <div className="row">
        {edit && (
          <button className="btn" disabled={busy} onClick={() => edit(app)}>
            编辑
          </button>
        )}
        <button
          className="btn primary"
          disabled={busy}
          onClick={async () => {
            setBusy(true);
            try {
              await write({ op: "app_trust", id: app.id, revision, trusted: true });
            } catch (e) {
              setError(String(e));
            } finally {
              setBusy(false);
            }
          }}
        >
          信任并打开
        </button>
      </div>
    </div>
  );
}

function Page({ tab, app, write, edit, sessionId, detached }: Props) {
  const local = app?.kind === "service" || app?.kind === "static";
  const [url, setUrl] = useState("");
  const [error, setError] = useState("");
  const [logs, setLogs] = useState<string | null>(null);
  const [reload, setReload] = useState(0);
  const [stopped, setStopped] = useState(false);
  const address = local ? url : app?.url || tab.url || "";
  const page = webAddress(address);
  const id = local ? app.id : null;
  useEffect(() => {
    if (!id || stopped) return;
    let alive = true;
    const lease = tab.id + "-" + crypto.randomUUID();
    const release = () => {
      alive = false;
      void runtime("release", id, lease).catch(() => {});
    };
    setError("");
    setUrl("");
    window.addEventListener("pagehide", release);
    void Promise.resolve()
      .then(async () => {
        if (!alive) return;
        const result = await runtime("open", id, lease);
        if (!alive) return release();
        if (!result.url || !webAddress(result.url)) throw Error("应用未返回可用地址");
        setUrl(result.url);
      })
      .catch((e) => {
        if (alive) setError(String(e));
      });
    return () => {
      window.removeEventListener("pagehide", release);
      release();
    };
  }, [id, tab.id, reload, stopped]);
  const refresh = () => {
    setError("");
    setStopped(false);
    setLogs(null);
    setReload((i) => i + 1);
  };
  const visit = async (input: string) => {
    const next = webAddress(input);
    if (!next) {
      setError("请使用不含凭据的 HTTP 或 HTTPS 地址");
      return;
    }
    try {
      await write({ op: "panel_update", panel: { id: tab.id, url: next.href, title: next.host } });
      setError("");
    } catch (e) {
      setError(String(e));
    }
  };
  return (
    <div className="wb-page">
      <div className="wb-address">
        <button className="btn ghost icon-button small" title="重新加载" aria-label="重新加载" onClick={refresh}>
          <Icon name="refresh" />
        </button>
        {app ? (
          <span title={app.name}>{app.name}</span>
        ) : (
          <form
            onSubmit={(e) => {
              e.preventDefault();
              void visit(String(new FormData(e.currentTarget).get("url")));
            }}
          >
            <input
              type="text"
              key={address}
              name="url"
              aria-label="网页地址"
              defaultValue={address}
              spellCheck={false}
              onFocus={(e) => e.target.select()}
            />
          </form>
        )}
        {!app && edit && (
          <button
            className="btn ghost icon-button small"
            title="保存为应用"
            aria-label="保存为应用"
            onClick={() => edit({ name: tab.title, url: address, kind: "web" })}
          >
            <Icon name="bookmark" />
          </button>
        )}
        {id && app?.kind === "service" && (
          <button
            className="btn ghost icon-button small"
            title="运行日志"
            aria-label="运行日志"
            aria-pressed={logs !== null}
            onClick={async () => {
              try {
                setLogs(logs === null ? (await runtime("logs", id)).text || "暂无日志" : null);
              } catch (e) {
                setError(String(e));
              }
            }}
          >
            <Icon name="list" />
          </button>
        )}
        {page && (
          <button
            className="btn ghost icon-button small"
            title="无法内嵌？在浏览器打开"
            aria-label="在浏览器打开"
            onClick={() => void openRemoteUrl(page.href)}
          >
            <Icon name="arrowUpRight" />
          </button>
        )}
      </div>
      {logs !== null && (
        <div className="wb-logs">
          <pre>{logs}</pre>
          {id && (
            <button
              className="btn small"
              onClick={async () => {
                if (!window.confirm("停止此服务？使用它的其他标签也会断开。")) return;
                try {
                  await runtime("stop", id);
                  setStopped(true);
                  setUrl("");
                  setLogs(null);
                } catch (e) {
                  setError(String(e));
                }
              }}
            >
              停止服务
            </button>
          )}
        </div>
      )}
      {error && (
        <Notice>
          {error}{" "}
          <button className="btn small" onClick={refresh}>
            重试
          </button>
        </Notice>
      )}
      {page ? (
        <WebFrame
          id={sessionId + ":" + tab.id}
          title={tab.title}
          url={page.href}
          local={local}
          reload={reload}
          retain={!app && !detached}
        />
      ) : (
        !error && (
          <div className="detail-empty">
            {stopped ? (
              <button className="btn" onClick={refresh}>
                重新启动
              </button>
            ) : local ? (
              "正在启动…"
            ) : (
              "地址不可用"
            )}
          </div>
        )
      )}
    </div>
  );
}

export default function Surface(props: Props) {
  const { tab, app, sessionId, active, cwd } = props;
  const [savedTarget, saveTarget] = useViewPreference(
    "workbench.target." + tab.id,
    "",
    (v): v is string => typeof v === "string" && /^[\w.-]{0,128}$/.test(v)
  );
  const [citeError, setCiteError] = useState("");
  const [target, setTarget] = useState("");
  const current = useRef(active);
  current.current = active;
  const onTarget = useCallback(
    (value: string) => {
      setTarget(value);
      if (/^[\w.-]{1,128}$/.test(value)) saveTarget(value);
    },
    [saveTarget]
  );
  const onCite = useCallback(
    (text: string) => {
      if (!current.current) return;
      if (props.detached) {
        setCiteError("");
        void invoke("panel_cite", { sessionId, panelId: tab.id, text: tab.title + " · " + tab.id + "\n" + text }).catch(
          (e) => setCiteError(String(e))
        );
      } else citePanelSelection(sessionId, text);
    },
    [sessionId, tab.id, tab.title, props.detached]
  );
  const available = tab.kind !== "app" || (app && (app.kind === "web" || app.trusted));
  useLayoutEffect(() => {
    if (!active || props.detached) return;
    const report = (visible: boolean) => {
      void invoke("panel_visible", { sessionId, panelId: tab.id, visible }).catch(() => {});
    };
    report(true);
    return () => report(false);
  }, [active, props.detached, sessionId, tab.id]);
  useLayoutEffect(() => {
    if (!active || !available) return;
    setPanelContext(sessionId, {
      id: tab.id,
      title: app?.name || tab.title,
      kind: app?.kind || tab.kind,
      url: app?.kind === "web" ? app.url : tab.url,
      appId: app?.id,
      target,
    });
    return () => setPanelContext(sessionId, null);
  }, [
    active,
    available,
    tab.id,
    tab.kind,
    tab.url,
    tab.title,
    app?.name,
    app?.kind,
    app?.id,
    app?.url,
    target,
    sessionId,
  ]);
  if (tab.kind === "terminal")
    return cwd ? (
      <>
        {citeError && <Notice>{citeError}</Notice>}
        <Suspense fallback={<div className="detail-empty">启动终端…</div>}>
          <Terminal panelId={tab.id} cwd={cwd} active={active} onCite={onCite} />
        </Suspense>
      </>
    ) : (
      <div className="detail-empty">当前会话没有可用的本地工作目录</div>
    );
  if (tab.kind === "app" && !app) return <div className="detail-empty">此项目无法使用该应用</div>;
  if (app && !available) return <Trust {...props} app={app} />;
  if (app?.kind === "mcp")
    return (
      <>
        {citeError && <Notice>{citeError}</Notice>}
        <McpPanel
          panelId={tab.id}
          appId={app.id}
          active={active}
          target={savedTarget}
          onTarget={onTarget}
          onCite={onCite}
        />
      </>
    );
  return <Page {...props} />;
}
