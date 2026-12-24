import { useBoard, byName } from "../../hooks/useBoard";
import BoardLoading from "../../components/BoardLoading";
import BoardToolbar, { boardCount } from "../../components/BoardToolbar";
import EmptyState from "../../components/EmptyState";
import DialogActions from "../../components/DialogActions";
import Notice from "../../components/Notice";
import { useCallback, useEffect, useRef, useState } from "react";
import { api } from "../../api";
import type { Route } from "../../app/routes";
import Icon from "../../components/Icon";
import AgentToolIcon from "../../components/AgentToolIcon";
import { Modal } from "../../components/common";
import PageHeader from "../../layout/PageHeader";
import { showToast } from "../../components/Toast";
import { useViewScroll, useViewState } from "../../hooks/useViewState";
import { AGENT_TOOL_LABELS, type PackageEntry, type PackageInventory } from "../../types";
import PackageToggle, { toggleScope, usePackageToggle } from "./PackageToggle";
import { isOfficial, entryState, originClassLabel, originLabel, packageDetailRoute, shortVersion } from "./packagePresentation";
import PackageImportDialog from "./PackageImportDialog";
import { packageCatalogCache, packageDetailCache, setPackageCatalogCache } from "./packageDetailCache";
import "./packages.css";

const EMPTY: PackageInventory = { packages: [], warnings: [] };

/** 可管理 = NoEnding can act on the package at all: toggle its switch and/or
 *  uninstall it through the AgentTool's own machinery. Enablement is a separate
 *  dimension shown as a badge. NoEnding built-ins follow the same rules —
 *  with neither capability they are simply unmanageable. */
type PackageTab = "managed" | "unmanaged";

export default function PackagesView({ navigate }: { navigate: (route: Route) => void }) {
  const [tab, setTab] = useViewState<PackageTab>("packages.tab", "managed");
  const [inventory, setInventory] = useState<PackageInventory>(() => packageCatalogCache ?? EMPTY);
  const [loading, setLoading] = useState(() => !packageCatalogCache);
  const [error, setError] = useState("");
  const [importing, setImporting] = useState(false);
  const [uninstalling, setUninstalling] = useState<PackageEntry | null>(null);
  const [uninstallBusy, setUninstallBusy] = useState(false);
  const request = useRef(0);

  const refresh = useCallback(async (silent = false) => {
    const seq = ++request.current;
    if (!silent && !packageCatalogCache) setLoading(true);
    setError("");
    try {
      const value = await api.listPackages();
      if (seq === request.current) {
        setPackageCatalogCache(value);
        setInventory(value);
      }
    } catch (e) {
      if (seq === request.current) {
        setError(String(e));
        if (!packageCatalogCache) setInventory(EMPTY);
      }
    } finally {
      if (seq === request.current && !silent) setLoading(false);
    }
  }, []);
  useEffect(() => {
    setImporting(false);
    void refresh(!!packageCatalogCache);
    return () => { ++request.current; };
  }, [refresh]);

  const board = useBoard("packages", [byName, { value: "tool", label: "运行工具" }], tab);
  const { query, viewMode, match } = board;
  const agents = [...new Set(inventory.packages.flatMap(entry => entry.agent ? [entry.agent] : []))];
  const isManaged = (entry: PackageEntry) =>
    entry.capabilities.toggle || entry.capabilities.uninstall;
  const categoryRows = inventory.packages.filter(entry => tab === "managed" ? isManaged(entry) : !isManaged(entry));
  const rows = categoryRows.filter(entry => {
    const status = entryState(entry);
    if (!match("tool", entry.agent ?? "none") || !match("origin", entry.origin)
      || !match("state", status === "unset" ? "disabled" : status)) return false;
    const term = query.trim().toLowerCase();
    return [entry.id, entry.agent && AGENT_TOOL_LABELS[entry.agent], entry.name, entry.description, entry.marketplace, entry.install_path]
      .some(field => field?.toLowerCase().includes(term));
  });
  const origins = new Map(categoryRows.map(entry => [entry.origin, originClassLabel(entry)]));
  const visibleRows = rows.sort((a, b) => (board.sort === "tool" && (a.agent ?? "").localeCompare(b.agent ?? ""))
    || a.name.localeCompare(b.name, "zh-Hans"));
  if (board.reverse) visibleRows.reverse();
  const scrollRef = useViewScroll("packages.scroll", !loading);

  const openDetail = (entry: PackageEntry) => navigate(packageDetailRoute(entry));
  const prefetch = (entry: PackageEntry) => {
    if (!packageDetailCache.has(entry.id)) {
      api.getPackageDetail(entry.id).then(detail => {
        if (detail) packageDetailCache.set(entry.id, detail);
      }).catch(() => {});
    }
  };

  const confirmUninstall = async () => {
    if (!uninstalling || uninstallBusy) return;
    setUninstallBusy(true);
    try {
      const result = await api.uninstallPackage(uninstalling.id);
      showToast(result.message);
      setPackageCatalogCache(null);
      packageDetailCache.delete(uninstalling.id);
      setUninstalling(null);
      await refresh();
    } catch (e) {
      setError(String(e));
      setUninstalling(null);
    } finally {
      setUninstallBusy(false);
    }
  };

  const { busy: toggling, toggle } = usePackageToggle(() => refresh(true), setError);

  // Enablement is its own filled badge: 启用 (accent, matching the power
  // switch) / 停用 (explicitly off or never written) / 未知 (the 运行工具
  // exposes no evidence — read-only boards).
  const stateBadge = (entry: PackageEntry) => {
    const state = entryState(entry);
    if (state === "enabled") return <span className="badge accent">启用</span>;
    if (state === "unknown") return <span className="badge">未知</span>;
    return <span className="badge">停用</span>;
  };

  const cardMeta = (entry: PackageEntry) => {
    if (isOfficial(entry) && entry.agent) return AGENT_TOOL_LABELS[entry.agent] + " · 内置";
    const parts = [entry.origin === "profile" ? originLabel(entry) : originClassLabel(entry)];
    return parts.filter(Boolean).join(" · ");
  };
  const cardMetaTitle = (entry: PackageEntry) => {
    const parts = [originClassLabel(entry)];
    if (entry.marketplace) parts.push(entry.marketplace);
    return parts.filter(Boolean).join(" · ");
  };

  const packageMeta = (entry: PackageEntry) => <span className="package-origin">
    <span className="truncate" title={cardMetaTitle(entry)}>{cardMeta(entry)}</span>
    {entry.version && <span className="package-version-text" title={entry.version}>v{shortVersion(entry.version)}</span>}
  </span>;

  // The owning agent tool is the most useful per-card identity, so it takes the
  // title icon slot; agentless imports fall back to the resource icon.
  const titleIcon = (entry: PackageEntry) => entry.agent
    ? <span role="img" aria-label={AGENT_TOOL_LABELS[entry.agent]} title={AGENT_TOOL_LABELS[entry.agent]}><AgentToolIcon agent={entry.agent} size={16} /></span>
    : <Icon name="puzzle" />;

  return <div className="main board-page packages-page">
    <PageHeader title="插件包" count={boardCount(loading ? undefined : visibleRows.length, categoryRows.length, board.active)} icon={<Icon name="puzzle" />} navigation={<div className="settings-seg icon-seg" role="group" aria-label="插件包管理状态">
        <button className={tab === "managed" ? "on" : ""} aria-pressed={tab === "managed"} aria-label="可管理" title="可管理（可启停或可卸载）" onClick={() => setTab("managed")}><Icon name="puzzle" /></button>
        <button className={tab === "unmanaged" ? "on" : ""} aria-pressed={tab === "unmanaged"} aria-label="不可管理" title="不可管理（仅查看）" onClick={() => setTab("unmanaged")}><Icon name="archive" /></button>
      </div>}
        actions={<>
      <button className="btn ghost icon-button" aria-label="导入插件包" title="导入本地插件包目录" disabled={loading} onClick={() => setImporting(true)}><Icon name="plus" /></button>
    </>} />
    <div className="board-scroll" ref={scrollRef}>
      <BoardToolbar board={board} searchLabel="搜索插件包" placeholder="搜索名称、说明、市场、路径或 ID"
        groups={[
          { key: "tool", label: "运行工具", options: agents.map(value => ({ value, label: AGENT_TOOL_LABELS[value] })) },
          { key: "origin", label: "来源", options: [...origins].map(([value, label]) => ({ value, label })) },
          { key: "state", label: "启用状态", options: [
            { value: "enabled", label: "已启用" }, { value: "disabled", label: "未启用" }, { value: "unknown", label: "未知" },
          ] },
        ]}/>
      {error && <Notice role="alert" >{error}</Notice>}
      <BoardLoading loading={loading && !error} viewMode={viewMode} />
      {inventory.warnings.length > 0 && <details className="package-warnings"><summary>部分来源无法读取（{inventory.warnings.length}）</summary>{inventory.warnings.map((warning, i) => <p key={i}>{warning}</p>)}</details>}
      {/* 列表与卡片是互斥结构：容器与条目都用视图专属 key，切换时整体卸载重挂，
          避免 React 原地复用 DOM 只改 className 造成卡片轮廓闪一帧（会话/AgentTool
          看板同一问题的既定修法）。 */}
      <section key={viewMode === "cards" ? "packages-cards" : "packages-list"}
        className={viewMode === "cards" ? "ws-grid board-grid package-cards" : "package-list"} aria-label="插件包">
        {!loading && !error && !visibleRows.length && <EmptyState title={tab === "managed" ? "没有可管理的插件包。" : "没有不可管理的插件包。"} />}
        {visibleRows.map(entry => viewMode === "cards" ? (
          <article key={`card-${entry.id}`} className="ws-card full package-card" tabIndex={0} role="button"
            onClick={() => openDetail(entry)}
            onPointerEnter={() => prefetch(entry)}
            onKeyDown={e => {
              if (e.target !== e.currentTarget) return;
              if (e.key === "Enter" || e.key === " ") { e.preventDefault(); openDetail(entry); }
            }}>
            <header className="ws-card-head">
              <h3 className="ws-card-title" title={entry.name}>
                {titleIcon(entry)}
                <span className="truncate">{entry.name}</span>
              </h3>
              <div className="ws-card-side">{stateBadge(entry)}</div>
            </header>
            <div className="ws-card-body">
              {entry.description && <p className="ws-card-desc" title={entry.description}>{entry.description}</p>}
            </div>
            <footer className="ws-card-meta">
              {packageMeta(entry)}
              {(toggleScope(entry) || entry.capabilities.uninstall) && <div className="ws-card-actions" onClick={e => e.stopPropagation()}>
                {entry.capabilities.uninstall && <button type="button" className="btn small ghost icon-button danger"
                  aria-label="卸载插件包" title="卸载插件包"
                  disabled={uninstallBusy}
                  onClick={() => setUninstalling(entry)}><Icon name="trash" /></button>}
                <PackageToggle entry={entry} disabled={toggling} onToggle={() => void toggle(entry)} />
              </div>}
            </footer>
          </article>
        ) : (
          <article key={`list-${entry.id}`} className="package-list-row">
            <button type="button" className="package-open" onClick={() => openDetail(entry)} onPointerEnter={() => prefetch(entry)}>
              <div className="package-list-title" title={entry.name}>
                {titleIcon(entry)}
                <span>{entry.name}</span>
                {stateBadge(entry)}
              </div>
              <div className="package-list-meta">
                {packageMeta(entry)}
                {entry.description && <span className="package-list-desc" title={entry.description}>{entry.description}</span>}
              </div>
            </button>
            {(toggleScope(entry) || entry.capabilities.uninstall) && <div className="package-list-actions">
              {entry.capabilities.uninstall && <button type="button" className="btn small ghost icon-button danger"
                aria-label="卸载插件包" title="卸载插件包"
                disabled={uninstallBusy}
                onClick={() => setUninstalling(entry)}><Icon name="trash" /></button>}
              <PackageToggle entry={entry} disabled={toggling} onToggle={() => void toggle(entry)} />
            </div>}
          </article>
        ))}
      </section>
    </div>
    {uninstalling && <Modal title="卸载插件包" onClose={() => { if (!uninstallBusy) setUninstalling(null); }}>
      <p>将通过 {uninstalling.agent ? AGENT_TOOL_LABELS[uninstalling.agent] : "该 运行工具"} 的原生命令卸载「{uninstalling.name}」。</p>
      <p className="small muted">注册表中的安装条目随卸载一起消失，作用域内的启停配置不再生效；已有终端需要重新加载。源目录不受影响。</p>
      <DialogActions>
        <button className="btn" disabled={uninstallBusy} onClick={() => setUninstalling(null)}>取消</button>
        <button className="btn danger" disabled={uninstallBusy} onClick={() => void confirmUninstall()}>{uninstallBusy ? "处理中…" : "卸载"}</button>
      </DialogActions>
    </Modal>}
    {importing && <PackageImportDialog
      onClose={() => setImporting(false)}
      onDone={message => {
        setImporting(false);
        setPackageCatalogCache(null);
        showToast(message);
        // Fresh entries come from each agent tool's own registry after install;
        // stay on the refreshed board instead of guessing the new entry id.
        void refresh();
      }} />}
  </div>;
}
