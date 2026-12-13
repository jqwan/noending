import { useCallback, useEffect, useState } from "react";
import "./settings.css";

import BackgroundSettings from "./BackgroundSettings";
import ContextSettings from "./ContextSettings";
import RemoteSettings from "./RemoteSettings";
import { remoteSettingsClient } from "./remoteSettingsTypes";
import PageHeader from "../../layout/PageHeader";
import { workspaceSettingsResource } from "./settingsResources";
import { copyToClipboard, openPath } from "../../components/common";
import { showToast } from "../../components/Toast";
import Icon from "../../components/Icon";

/** Settings：设置页合并为统一平铺视图，聚焦于主题外观、摘要提取与本地存储数据。 */
export default function SettingsView({ backgroundRequest }: { backgroundRequest?: number }) {
  return (
    <div className="main settings-page">
      <PageHeader title="设置" icon={<Icon name="settings" />} />
      <div className="settings-pane">
        <AppearanceSettings />
        <BackgroundSettings focusRequest={backgroundRequest} />
        <ContextSettings />
        <RemoteSettings client={remoteSettingsClient} />
        <WorkspaceStorageSettings />
      </div>
    </div>
  );
}

type Theme = "system" | "light" | "dark";
const THEME_LABELS: Record<Theme, string> = { system: "跟随系统", light: "浅色", dark: "深色" };
function AppearanceSettings() {
  const [theme, setTheme] = useState<Theme>(() => {
    const saved = localStorage.getItem("noending.theme");
    return saved === "light" || saved === "dark" ? saved : "system";
  });

  const apply = (t: Theme) => {
    setTheme(t);
    if (t === "system") {
      localStorage.removeItem("noending.theme");
      delete document.documentElement.dataset.theme;
    } else {
      localStorage.setItem("noending.theme", t);
      document.documentElement.dataset.theme = t;
    }
  };

  return (
    <section className="ui-section">
      <div className="settings-section-header">
        <div>
          <h3 style={{ display: "flex", alignItems: "center", gap: 8, marginTop: 0 }}>
            <Icon name="palette" />
            <span>主题外观</span>
          </h3>
          <p className="muted small" style={{ margin: "4px 0 0" }}>
            选择应用色彩模式，跟随系统时自动切换浅色与深色。
          </p>
        </div>
      </div>
      <div className="theme-options" role="group" aria-label="主题">
        {(Object.keys(THEME_LABELS) as Theme[]).map((t) => (
          <button key={t} className={theme === t ? "on" : ""} aria-pressed={theme === t} onClick={() => apply(t)}>
            <span className={`theme-preview theme-preview-${t}`} aria-hidden="true"><span /><span /></span>
            {THEME_LABELS[t]}
          </button>
        ))}
      </div>
    </section>
  );
}


/** `home_source` 的中文说明。 */
function homeSourceLabel(source: string | null | undefined): string {
  switch (source) {
    case "explicit_env":
      return "环境变量 NOENDING_HOME";
    case "bootstrap":
      return "应用配置记录";
    case "default_home":
      return "系统默认路径";
    case null:
    case undefined:
    case "":
      return "未知来源";
    default:
      return source;
  }
}

/** 可交互路径链接：点击在系统文件管理器中打开。 */
function ClickablePath({ path, title }: { path: string; title?: string }) {
  return (
    <span
      role="button"
      tabIndex={0}
      className="path-link mono"
      style={{ wordBreak: "break-all" }}
      title={title ?? `${path} · 点击在文件管理器中打开`}
      onClick={() => void openPath(path)}
      onKeyDown={(e) => {
        if (e.key === "Enter" || e.key === " ") {
          e.preventDefault();
          void openPath(path);
        }
      }}
    >
      {path}
    </span>
  );
}

/** 路径复制小图标按钮。 */
function CopyButton({ value, title = "复制路径" }: { value: string; title?: string }) {
  const [copied, setCopied] = useState(false);
  const onCopy = async (e: React.MouseEvent) => {
    e.stopPropagation();
    const ok = await copyToClipboard(value);
    if (ok) {
      setCopied(true);
      setTimeout(() => setCopied(false), 2000);
      showToast("已复制到剪贴板");
    }
  };
  return (
    <button
      type="button"
      className={`btn ghost icon-button small detail-field-copy${copied ? " copied" : ""}`}
      title={copied ? "已复制" : title}
      aria-label={copied ? "已复制" : title}
      onClick={onCopy}
    >
      <Icon name={copied ? "check" : "copy"} />
    </button>
  );
}

function WorkspaceStorageSettings() {
  const settings = workspaceSettingsResource.useValue("settings") ?? null;
  const [failed, setFailed] = useState(false);
  const [refreshing, setRefreshing] = useState(false);

  const load = useCallback(() => {
    setRefreshing(true);
    workspaceSettingsResource.revalidate("settings")
      .then(() => { setFailed(false); })
      .catch((e) => { console.error(e); setFailed(true); })
      .finally(() => setRefreshing(false));
  }, []);
  useEffect(load, [load]);

  if (!settings) {
    return (
      <section className="ui-section">
        <div className="settings-section-header">
          <div>
            <h3>数据存储目录</h3>
            <p className="muted small" style={{ margin: "4px 0 0" }}>
              查看数据库、智能体档案与运行日志的固定存储位置。
            </p>
          </div>
        </div>
        {failed ? (
          <>
            <div className="l1-none">
              读取数据存储配置失败，请检查文件系统权限或稍后重试。
            </div>
            <div className="invite" style={{ marginTop: 10 }}>
              <button className="btn small" onClick={load}>重试</button>
            </div>
          </>
        ) : (
          <div className="muted small" style={{ padding: "16px 0" }}>正在读取存储配置…</div>
        )}
      </section>
    );
  }

  return (
    <section className="ui-section">
      <div className="settings-section-header">
        <div>
          <h3 style={{ display: "flex", alignItems: "center", gap: 8, margin: 0 }}>
            <Icon name="database" />
            <span>数据存储目录</span>
          </h3>
          <p className="muted small" style={{ margin: "4px 0 0" }}>
            查看数据库、智能体档案与运行日志的固定存储位置。
          </p>
        </div>
        <button
          className="btn small ghost icon-button"
          title="重新读取存储配置"
          aria-label="重新读取存储配置"
          onClick={load}
          disabled={refreshing}
        >
          <Icon name="refresh" />
        </button>
      </div>

      <div className="inset-card settings-storage-card">
        <div className="settings-storage-card-header">
          <div className="settings-storage-card-title">
            <Icon name="folder" />
            <span>存储根目录</span>
            <span className="badge" title="系统环境变量标识：NOENDING_HOME">NOENDING_HOME</span>
            <span className="badge" title="路径来源">{homeSourceLabel(settings.home_source)}</span>
          </div>
        </div>

        <div className="settings-storage-path-box">
          <div className="settings-storage-path-text">
            <ClickablePath path={settings.noending_home} />
          </div>
          <CopyButton value={settings.noending_home} title="复制存储根目录路径" />
        </div>

        <div className="muted small" style={{ margin: 0 }}>
          存放应用数据、智能体档案、运行缓存与日志。
        </div>
      </div>

      <div className="settings-storage-subpaths">
        <div className="settings-storage-subpath-item">
          <div className="settings-storage-subpath-header">
            <div className="settings-storage-subpath-title">
              <Icon name="database" />
              <span>SQLite 数据库</span>
            </div>
            <CopyButton value={settings.db_path} title="复制数据库路径" />
          </div>
          <div className="settings-storage-subpath-path">
            <ClickablePath path={settings.db_path} />
          </div>
          <div className="muted small" style={{ margin: 0 }}>
            本地数据库文件，记录任务图、会话流与配置元数据。
          </div>
        </div>
      </div>

      {failed && (
        <div className="badge warn" style={{ marginTop: 12, padding: "8px 12px", display: "inline-block" }}>
          重新读取失败，显示的是上一次成功读取的结果。
        </div>
      )}
    </section>
  );
}
