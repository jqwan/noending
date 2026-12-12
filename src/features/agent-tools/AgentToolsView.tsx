import BoardToolbar from "../../components/BoardToolbar";
import { DetailPanelProvider } from "../../components/DetailLayout";
import { DetailList, DetailListRow, DetailSection } from "../../components/DetailSection";
import CompactPath from "../../components/CompactPath";
import DialogActions from "../../components/DialogActions";
import { useOperationState } from "../../hooks/useOperationState";
import { useObjectMatches, ObjectSearchFeedback } from "../search/useObjectMatches";
import { useCallback, useEffect, useMemo, useState } from "react";
import { useViewPreference, preferenceValues, useViewScroll } from "../../hooks/useViewState";
import { useLoadingDelay } from "../../hooks/useLoadingDelay";
import { listen } from "@tauri-apps/api/event";
import { api } from "../../api";
import "./agent-tools.css";
import { onEvent, EVT_SYNCED, type Route } from "../../app/routes";
import { agentToolsCache, clearAgentToolsCache, toolStatusResource } from "./agentToolsCache";

import AgentToolConfiguration from "./AgentToolConfiguration";
import DesktopAuthorizationStatus from "./DesktopAuthorizationStatus";
import AgentToolPackagesSection from "../packages/AgentToolPackagesSection";
import AgentToolIcon from "../../components/AgentToolIcon";
import Icon from "../../components/Icon";
import PageHeader from "../../layout/PageHeader";
import { copyToClipboard, Modal, openPath, timeAgo } from "../../components/common";
import CustomSelect from "../../components/CustomSelect";
import { showToast } from "../../components/Toast";
import { open as openDialog } from "@tauri-apps/plugin-dialog";

export { clearAgentToolsCache };
import {
  AGENT_TOOL_LABELS,
  type AgentTool,
  type AgentToolStatusEntry,
  type IngestSource,
  type IngestTaskStatus,
} from "../../types";

const ALL_TOOLS = Object.keys(AGENT_TOOL_LABELS) as AgentTool[];

type OpenMethod = "terminal" | "desktop";

type SurfaceMode = "tui" | "desktop";
type ReadinessFilter = "all" | "ready" | "unready";
type ToolSortKey = "recent" | "name" | "sessions";

interface SessionFormat {
  id: string;
  label: string;
  agent: AgentTool;
  defaultPath?: string;
  methods: OpenMethod[];
}

const SESSION_FORMATS: SessionFormat[] = [
  { id: "codex", label: "Codex 会话", agent: "codex", defaultPath: "~/.codex/sessions", methods: ["desktop"] },
  { id: "claude_code", label: "Claude Code 会话", agent: "claude_code", defaultPath: "~/.claude/projects", methods: ["terminal"] },
  { id: "pi", label: "Pi 会话", agent: "pi", defaultPath: "~/.pi/agent/sessions", methods: ["terminal"] },
  { id: "dsh", label: "DSH 会话", agent: "dsh", defaultPath: "~/.dsh", methods: ["desktop"] },
  { id: "qoder", label: "Qoder 会话（CN / 国际版）", agent: "qoder", defaultPath: "~/.qoder-cn", methods: ["desktop"] },
  { id: "workbuddy", label: "WorkBuddy 会话", agent: "workbuddy", defaultPath: "~/.workbuddy", methods: ["desktop"] },
  { id: "zcode", label: "ZCode 会话", agent: "zcode", defaultPath: "~/.zcode", methods: ["desktop"] },
  { id: "antigravity_desktop", label: "Desktop 格式", agent: "antigravity", defaultPath: "~/.gemini/antigravity", methods: ["desktop"] },
  { id: "antigravity_cli", label: "CLI 格式", agent: "antigravity", defaultPath: "~/.gemini/antigravity-cli", methods: ["terminal"] },
];

function formatOf(src: IngestSource): string {
  if (src.agent !== "antigravity") return src.agent;
  return src.path.includes("antigravity-cli") ? "antigravity_cli" : "antigravity_desktop";
}

export function extractVersion(raw?: string | null): string {
  if (!raw) return "";
  const match = raw.match(/\b\d+(\.\d+)+(-[a-zA-Z0-9.]+)?\b/);
  return match ? match[0] : raw.trim();
}

function formatCliStatus(agent: AgentTool, entry?: AgentToolStatusEntry): string {
  if (!entry?.terminal_cli) {
    return "无终端 CLI";
  }
  if (!entry?.detected) {
    return "未检测到CLI";
  }
  const ver = extractVersion(entry.version);
  if (!ver) return `${AGENT_TOOL_LABELS[agent]} CLI 已就绪`;
  return `${AGENT_TOOL_LABELS[agent]} CLI ${ver.startsWith("v") ? ver : `v${ver}`}`;
}

/** 排队中与执行中的任务都保持忙碌状态。 */
function isTaskRunning(s: IngestTaskStatus | null): boolean {
  return Boolean(s && !s.finished_at);
}

/** 作用域中文说明 */
function scopeLabel(scope: string, sources: IngestSource[]): string {
  if (scope === "reconcile_all") return "增量扫描全部来源";
  const path = (prefix: string) =>
    sources.find((s) => scope === `${prefix}${s.id}`)?.path;
  if (scope.startsWith("reconcile_source:")) return `增量扫描 ${path("reconcile_source:") ?? "单个来源"}`;
  if (scope.startsWith("reingest_source:")) return `全量重扫 ${path("reingest_source:") ?? "单个来源"}`;
  if (scope.startsWith("refresh_session:")) return "刷新单个会话";
  return scope;
}

function SourceRow({
  src,
  running,
  onScan,
  onReingest,
  onRemove,
  onCopy,
}: {
  src: IngestSource;
  running: boolean;
  onScan: (id: string) => void;
  onReingest: (src: IngestSource) => void;
  onRemove: (src: IngestSource) => void;
  onCopy: (path: string) => void;
}) {
  return <DetailListRow icon={<Icon name="folder" />}
    title={<CompactPath path={src.path} />} titleHint={src.path}
    onOpen={() => void openPath(src.path)}
    meta={<>
      {src.origin === "default" && <span className="badge" title="按当前 运行工具 默认存储目录登记">默认</span>}
      {!src.exists && <span className="badge warn" title="目录不存在">目录不存在</span>}
    </>}
    actions={<>
      <button type="button" className="btn ghost icon-button small" onClick={() => void onCopy(src.path)} aria-label="复制完整路径" title="复制完整路径"><Icon name="copy" /></button>
      <button type="button" className="btn ghost icon-button small" disabled={running} onClick={() => onScan(src.id)} aria-label="增量同步" title="增量同步"><Icon name="refresh" /></button>
      {src.origin === "user" && <button type="button" className="btn ghost icon-button small" disabled={running} onClick={() => onRemove(src)} aria-label="移除此自定义目录" title="移除目录"><Icon name="trash" /></button>}
      <button type="button" className="btn small ghost" disabled={running} onClick={() => onReingest(src)} title="全量同步">全量同步</button>
    </>}
  />;
}

export default function AgentToolsView({
  navigate,
  initialTool,
}: {
  navigate: (r: Route) => void;
  initialTool?: AgentTool;
}) {
  const toolStatus = toolStatusResource.useValue("agent-tools") ?? null;
  const [sources, setSources] = useState<IngestSource[]>(() => agentToolsCache.sources ?? []);
  const [status, setStatus] = useState<IngestTaskStatus | null>(() => agentToolsCache.status);
  const sync = useOperationState("sync");
  const [requestRunning, setRunning] = useState(false);
  const running = requestRunning || sync.busy || sync.checking;
  const [error, setError] = useState("");
  const [reingestTarget, setReingestTarget] = useState<IngestSource | null>(null);
  const [surface, setSurface] = useViewPreference<SurfaceMode>("agents.surface", "tui", preferenceValues("tui", "desktop"));
  const [readinessFilter, setReadinessFilter] = useViewPreference<ReadinessFilter>("agents.readiness", "all", preferenceValues("all", "ready", "unready"));
  const [searchQuery, setSearchQuery] = useState("");
  const [viewMode, setViewMode] = useViewPreference<"cards" | "list">("agents.viewMode", "cards", preferenceValues("cards", "list"));
  const [sessionCounts, setSessionCounts] = useState<Record<string, number>>(() => agentToolsCache.sessionCounts ?? {});
  const [latestActivities, setLatestActivities] = useState<Partial<Record<AgentTool, string>>>(() => agentToolsCache.latestActivities ?? {});
  const [sort, setSort] = useViewPreference<ToolSortKey>("agents.sort", "recent", preferenceValues("recent", "name", "sessions"));
  const scrollRef = useViewScroll("agents.scroll", toolStatus !== null);
  const showSkeleton = useLoadingDelay(toolStatus === null);

  const clearMessages = () => setError("");

  const reloadStatus = useCallback(async () => {
    try {
      const s = await api.getIngestionStatus();
      agentToolsCache.status = s;
      setStatus(s);
      setRunning(isTaskRunning(s));
    } catch (e) {
      console.error(e);
    }
  }, []);

  const reloadSources = useCallback(async () => {
    try {
      const res = await api.listIngestSources();
      agentToolsCache.sources = res;
      setSources(res);
    } catch (e) {
      setError(String(e));
    }
  }, []);

  const reloadAgents = useCallback(async () => {
    try {
      await toolStatusResource.refresh("agent-tools");
    } catch (e) {
      setError(String(e));
    }
  }, []);

  const reloadSessions = useCallback(async () => {
    try {
      const [counts, activities] = await Promise.all([
        api.getSessionCountsByTool(),
        api.getToolLatestActivities(),
      ]);
      agentToolsCache.sessionCounts = counts;
      agentToolsCache.latestActivities = activities;
      setSessionCounts(counts);
      setLatestActivities(activities);
    } catch (e) {
      console.error(e);
    }
  }, []);

  const reloadAll = useCallback(async () => {
    await Promise.all([reloadAgents(), reloadSources(), reloadStatus(), reloadSessions()]);
  }, [reloadAgents, reloadSources, reloadStatus, reloadSessions]);

  useEffect(() => {
    void reloadAll();
  }, [reloadAll]);

  // 后台摄入事件监听：任务完成时重查最新摄入状态，若队列中已无 running 任务才解除忙碌
  useEffect(() => {
    const unlisten = listen("ingestion-completed", () => {
      void reloadSources();
      void reloadStatus();
    });
    return () => {
      void unlisten.then((f) => f());
    };
  }, [reloadSources, reloadStatus]);

  useEffect(() => onEvent(EVT_SYNCED, reloadAll), [reloadAll]);

  const copyPath = async (p: string) => {
    const ok = await copyToClipboard(p);
    showToast(ok ? "已复制" : "复制失败");
  };

  const handleRemoveSource = async (src: IngestSource) => {
    clearMessages();
    try {
      await api.removeIngestSource(src.id);
      showToast("已移除来源目录");
      await reloadSources();
    } catch (e) {
      setError(String(e));
      showToast(`移除失败：${String(e)}`);
    }
  };

  const handleScanSource = async (srcId: string) => {
    clearMessages();
    setRunning(true);
    try {
      await api.reconcileSource(srcId);
      showToast("正在增量同步…");
      await reloadStatus();
    } catch (e) {
      setRunning(false);
      setError(String(e));
    }
  };

  const handleConfirmReingest = async () => {
    const target = reingestTarget;
    setReingestTarget(null);
    if (!target) return;
    clearMessages();
    setRunning(true);
    try {
      await api.reingestSource(target.id);
      showToast("正在全量同步…");
      await reloadStatus();
    } catch (e) {
      setRunning(false);
      setError(String(e));
    }
  };

  const handleScanAgent = async (agent: AgentTool) => {
    clearMessages();
    const agentSources = sources.filter((s) => s.agent === agent);
    if (agentSources.length === 0) {
      showToast(`${AGENT_TOOL_LABELS[agent]} 暂无来源目录`);
      return;
    }
    setRunning(true);
    try {
      for (const source of agentSources) {
        await api.reconcileSource(source.id);
      }
      showToast(`正在增量同步 ${AGENT_TOOL_LABELS[agent]}…`);
      await reloadStatus();
    } catch (e) {
      setRunning(false);
      setError(String(e));
    }
  };

  const handleScanAll = async () => {
    clearMessages();
    setRunning(true);
    try {
      if (initialTool) {
        for (const source of sources.filter((s) => s.agent === initialTool)) await api.reconcileSource(source.id);
      } else await api.reconcileAll();
      showToast("正在增量同步…");
      await reloadStatus();
    } catch (e) {
      setRunning(false);
      setError(String(e));
    }
  };

  const handlePickAndAddSource = async (agent: AgentTool, defaultPath?: string) => {
    clearMessages();
    try {
      const picked = await openDialog({
        directory: true,
        multiple: false,
        title: `选择 ${AGENT_TOOL_LABELS[agent]} 会话来源目录`,
        defaultPath: defaultPath || undefined,
      });
      if (!picked) return;
      const targetPath = typeof picked === "string" ? picked.trim() : picked;
      if (!targetPath) return;

      await api.addIngestSource(agent, targetPath);
      showToast("已添加来源目录");
      await reloadSources();
    } catch (e) {
      setError(String(e));
      showToast(`添加来源目录失败：${String(e)}`);
    }
  };

  const surfaceCandidates = useMemo(() => ALL_TOOLS.filter((agent) => {
    const entry = toolStatus?.[agent];
    if (initialTool) return agent === initialTool;

    if (surface === "tui") {
      return Boolean(entry?.terminal_cli);
    }
    if (surface === "desktop") {
      return Boolean(entry?.desktop_app);
    }
    return true;
  }), [toolStatus, initialTool, surface]);


  const candidates = useMemo(() => {
    if (readinessFilter === "all") return surfaceCandidates;
    return surfaceCandidates.filter((agent) => {
      const entry = toolStatus?.[agent];
      const isReady = surface === "tui"
        ? Boolean(entry?.detected)
        : Boolean(entry?.desktop_app_present);
      return readinessFilter === "ready" ? isReady : !isReady;
    });
  }, [surfaceCandidates, readinessFilter, toolStatus, surface]);

  const sorters: Record<ToolSortKey, (a: AgentTool, b: AgentTool) => number> = useMemo(() => ({
    recent: (a, b) => {
      const timeA = latestActivities[a] ?? "";
      const timeB = latestActivities[b] ?? "";
      if (timeA || timeB) {
        if (timeA && timeB) {
          const diff = timeB.localeCompare(timeA);
          if (diff !== 0) return diff;
        } else {
          return timeA ? -1 : 1;
        }
      }
      const readyA = Boolean(
        surface === "tui" ? toolStatus?.[a]?.detected : toolStatus?.[a]?.desktop_app_present
      );
      const readyB = Boolean(
        surface === "tui" ? toolStatus?.[b]?.detected : toolStatus?.[b]?.desktop_app_present
      );
      if (readyA !== readyB) return readyA ? -1 : 1;
      return AGENT_TOOL_LABELS[a].localeCompare(AGENT_TOOL_LABELS[b], "zh-Hans");
    },
    name: (a, b) => AGENT_TOOL_LABELS[a].localeCompare(AGENT_TOOL_LABELS[b], "zh-Hans"),
    sessions: (a, b) => {
      const countA = sessionCounts[a] ?? 0;
      const countB = sessionCounts[b] ?? 0;
      if (countA !== countB) return countB - countA;
      const readyA = Boolean(
        surface === "tui" ? toolStatus?.[a]?.detected : toolStatus?.[a]?.desktop_app_present
      );
      const readyB = Boolean(
        surface === "tui" ? toolStatus?.[b]?.detected : toolStatus?.[b]?.desktop_app_present
      );
      if (readyA !== readyB) return readyA ? -1 : 1;
      return AGENT_TOOL_LABELS[a].localeCompare(AGENT_TOOL_LABELS[b], "zh-Hans");
    },
  }), [latestActivities, toolStatus, sessionCounts, surface]);

  const sortedCandidates = useMemo(() => {
    return [...candidates].sort(sorters[sort]);
  }, [candidates, sorters, sort]);

  const search = useObjectMatches("agent_tool", initialTool ? "" : searchQuery, sortedCandidates, sortedCandidates);
  const visibleAgents = search.pending || search.error ? [] : sortedCandidates.filter(agent => !search.ids || search.ids.has(agent));

  if (initialTool) {
    const entry = toolStatus?.[initialTool];
    const agentSources = sources.filter((s) => s.agent === initialTool);
    const agentFormats = SESSION_FORMATS.filter((f) => f.agent === initialTool);

    return (
      <DetailPanelProvider kind="agent"><div className="main agents-page agent-detail-page detail-page">
        <PageHeader
          title={AGENT_TOOL_LABELS[initialTool]} icon={<AgentToolIcon agent={initialTool} size={18} />}
          actions={
            <>
            <button
              className="btn ghost icon-button"
              disabled={running || agentSources.length === 0}
              onClick={handleScanAll}
              aria-label="增量同步全部"
              title="增量同步当前 运行工具 来源目录"
            >
              <Icon name="refresh" className={running ? "spinning" : ""} />
            </button>
            <DesktopAuthorizationStatus key={initialTool} agent={initialTool} />
            </>
          }
        />

        <div className="agents-content">
          {error && (
            <div className="badge warn" style={{ marginBottom: 14, overflowWrap: "anywhere", display: "block", padding: "8px 12px" }}>
              {error}
            </div>
          )}

          <AgentToolConfiguration
            key={initialTool}
            agent={initialTool}
            entry={entry}
            reload={reloadAgents}
            navigate={navigate}
            packagesSection={<AgentToolPackagesSection agent={initialTool} navigate={navigate} />}
            sourcesSection={
              <DetailSection sectionId="sources" label="历史会话来源" className="agent-detail-sources" title={<>
                  <Icon name="folder" />
                  <span>历史会话来源（{agentSources.length}）</span>
                </>}>

                {agentFormats.map((fmt, fIdx) => {
                  const formatSources = agentSources.filter((s) => formatOf(s) === fmt.id);
                  const isMultiFormat = agentFormats.length > 1;

                  return (
                    <div
                      key={fmt.id}
                      style={{
                        paddingTop: isMultiFormat && fIdx > 0 ? 12 : 0,
                        borderTop: isMultiFormat && fIdx > 0 ? "1px solid var(--border-subtle)" : undefined,
                      }}
                    >
                      {/* 多格式 运行工具（如 Antigravity）展示格式区分标题 */}
                      {isMultiFormat && (
                        <div
                          className="row between"
                          style={{
                            alignItems: "center",
                            gap: 10,
                            flexWrap: "wrap",
                            paddingBottom: 6,
                            marginBottom: 6,
                            borderBottom: "1px solid var(--border-subtle)",
                          }}
                        >
                          <span style={{ fontSize: "var(--font-size-base)", fontWeight: "var(--weight-semibold)" }}>{fmt.label}</span>
                          <span className="badge" title="打开方式">
                            {fmt.methods[0] === "terminal" ? "TUI" : "Desktop"}
                            {fmt.methods[0] === "desktop" && entry != null && !entry.desktop_app_present ? " · 未安装" : ""}
                          </span>
                        </div>
                      )}

                      {/* 来源目录列表 */}
                      <DetailList label="会话来源列表">
                        {formatSources.length === 0 ? (
                          <div className="muted small" style={{ padding: "8px 0" }}>
                            未配置监控来源目录。
                          </div>
                        ) : (
                          formatSources.map((src) => (
                            <SourceRow
                              key={src.id}
                              src={src}
                              running={running}
                              onScan={handleScanSource}
                              onReingest={setReingestTarget}
                              onRemove={handleRemoveSource}
                              onCopy={copyPath}
                            />
                          ))
                        )}

                        <button
                          className="btn small ghost"
                          style={{ marginTop: 8 }}
                          disabled={running}
                          onClick={() => void handlePickAndAddSource(initialTool, fmt.defaultPath)}
                        >
                          + 添加来源目录
                        </button>
                      </DetailList>
                    </div>
                  );
                })}
              </DetailSection>
            }
          />
        </div>

        {/* 全量同步确认 Modal */}
        {reingestTarget && (
          <Modal title="全量同步" onClose={() => setReingestTarget(null)}>
            <p className="small" style={{ marginTop: 0 }}>
              将从头重新同步 <span className="mono">{reingestTarget.path}</span> 的全部会话文件。
            </p>
            <p className="small" style={{ color: "var(--text-secondary)" }}>
              未变化的消息、会话、任务关联和已有 Context 将保留。
              <strong>完整读取成功后，将清理已失效的旧消息</strong>；读取或解析失败时保留上次可靠的消息结果。
            </p>
            <DialogActions>
              <button className="btn" onClick={() => setReingestTarget(null)}>
                取消
              </button>
              <button className="btn primary" onClick={() => void handleConfirmReingest()}>
                全量同步
              </button>
            </DialogActions>
          </Modal>
        )}
      </div></DetailPanelProvider>
    );
  }

  return (
    <div className="main board-page agents-page">
      <PageHeader
        title="运行工具" icon={<Icon name="agent" />}
        navigation={<div className="settings-seg icon-seg" role="group" aria-label="运行工具运行界面">
              <button
                className={surface === "tui" ? "on" : ""}
                aria-pressed={surface === "tui"}
                aria-label="TUI"
                title="TUI"
                onClick={() => setSurface("tui")}
              >
                <Icon name="terminal" />
              </button>
              <button
                className={surface === "desktop" ? "on" : ""}
                aria-pressed={surface === "desktop"}
                aria-label="桌面端"
                title="桌面端"
                onClick={() => setSurface("desktop")}
              >
                <Icon name="desktop" />
              </button>
            </div>}
        actions={<>
            <button
              className="btn ghost icon-button"
              disabled={running || sources.length === 0}
              onClick={handleScanAll}
              title="增量同步全部来源"
              aria-label="增量同步全部"
            >
              <Icon name="refresh" className={running ? "spinning" : ""} />
            </button>
          </>
        }
      />

      <div className="board-scroll" ref={scrollRef}>
        {/* 顶部工具栏与筛选，使用 board-toolbar 固定吸顶 */}
        <BoardToolbar searchLabel="搜索运行工具" placeholder="搜索运行工具…" query={searchQuery} onQueryChange={setSearchQuery} className="agents-board-toolbar">
          <div className="toolbar ws-controls">
            <div className="ws-controls-group">
              <div className="ws-control">
                <span className="muted small">状态</span>
                <CustomSelect
                  value={readinessFilter}
                  onChange={(val) => setReadinessFilter(val as ReadinessFilter)}
                  ariaLabel="状态"
                  options={[
                    { value: "all", label: "全部" },
                    { value: "ready", label: "已就绪" },
                    { value: "unready", label: "未就绪" },
                  ]}
                />
              </div>

              <div className="ws-control">
                <span className="muted small">排序</span>
                <CustomSelect
                  value={sort}
                  onChange={(val) => setSort(val as ToolSortKey)}
                  ariaLabel="排序"
                  options={[
                    { value: "recent", label: "最近活动" },
                    { value: "name", label: "名称" },
                    { value: "sessions", label: "会话数" },
                  ]}
                />
              </div>

              {(searchQuery.trim() || readinessFilter !== "all") && (
                <button
                  className="btn small ghost"
                  onClick={() => {
                    setSearchQuery("");
                    setReadinessFilter("all");
                  }}
                >
                  清除筛选
                </button>
              )}
            </div>

            <div className="ws-controls-meta">
              <span className="muted small">
                {(searchQuery.trim() || readinessFilter !== "all")
                  ? `显示 ${visibleAgents.length} / 共 ${surfaceCandidates.length} 项`
                  : `共 ${surfaceCandidates.length} 项`}
              </span>
              <div className="settings-seg icon-seg" role="group" aria-label="展示方式">
                <button
                  className={viewMode === "cards" ? "on" : ""}
                  aria-pressed={viewMode === "cards"}
                  aria-label="卡片视图"
                  title="卡片视图"
                  onClick={() => setViewMode("cards")}
                >
                  <Icon name="grid" />
                </button>
                <button
                  className={viewMode === "list" ? "on" : ""}
                  aria-pressed={viewMode === "list"}
                  aria-label="列表视图"
                  title="列表视图"
                  onClick={() => setViewMode("list")}
                >
                  <Icon name="list" />
                </button>
              </div>
            </div>
          </div>

          {(status || running) && (
            <div className="muted small agents-sync-status-strip" style={{ overflowWrap: "anywhere" }}>
              {running || !status?.finished_at ? (
                <>
                  最近一次同步：{status ? scopeLabel(status.scope, sources) : "刷新单个会话"} · 正在同步中
                  {status?.error && <span style={{ color: "var(--warning)", marginLeft: 6 }}>（{status.error}）</span>}
                </>
              ) : (
                <>
                  最近一次同步：{scopeLabel(status.scope, sources)} · 同步发现 {status.discovered} 条记录 · 写入 {status.messages} 条新消息
                  {status.finished_at ? <span> · {timeAgo(status.finished_at)}</span> : null}
                  {status.error && <span style={{ color: "var(--warning)", marginLeft: 6 }}>（{status.error}）</span>}
                </>
              )}
            </div>
          )}
        </BoardToolbar>

        <div className="agents-content">
          {error && (
            <div className="badge warn" style={{ marginBottom: 14, overflowWrap: "anywhere", display: "block", padding: "8px 12px" }}>
              {error}
            </div>
          )}

          {/* 运行工具 展示 */}
          {toolStatus === null ? (
            showSkeleton ? (
              viewMode === "cards" ? (
                <div className="ws-grid board-grid" key="agents-skeleton-cards" role="status" aria-busy="true">
                  {Array.from({ length: 6 }).map((_, i) => (
                    <div key={i} className="skeleton card" style={{ minHeight: 132 }} />
                  ))}
                </div>
              ) : (
                <div className="agent-list" key="agents-skeleton-list" aria-busy="true">
                  {Array.from({ length: 6 }).map((_, i) => (
                    <div key={i} className="skeleton" style={{ height: 64, borderRadius: "var(--radius-md)", marginBottom: 8 }} />
                  ))}
                </div>
              )
            ) : null
          ) : viewMode === "cards" ? (
            <div className="ws-grid board-grid" key="agents-cards">
              {visibleAgents.map((agent) => {
                const entry = toolStatus?.[agent];
                const agentSources = sources.filter((s) => s.agent === agent);
                const hasCli = Boolean(entry?.terminal_cli);
                const hasDesktop = Boolean(entry?.desktop_app);

                return (
                  <article
                    key={`card-${agent}`}
                    id={`agent-card-${agent}`}
                    className="ws-card full agent-card"
                    tabIndex={0}
                    role="button"
                    aria-label={`查看 ${AGENT_TOOL_LABELS[agent]} 运行工具详情`}
                    onClick={() => navigate({ view: "agent-tools", agent })}
                    onKeyDown={(e) => {
                      if (e.target !== e.currentTarget) return;
                      if (e.key === "Enter" || e.key === " ") {
                        e.preventDefault();
                        navigate({ view: "agent-tools", agent });
                      }
                    }}
                  >
                    <header className="ws-card-head">
                      <h3 className="ws-card-title" title={AGENT_TOOL_LABELS[agent]}>
                        <AgentToolIcon agent={agent} size={18} />
                        <span className="truncate">{AGENT_TOOL_LABELS[agent]}</span>
                      </h3>
                      <div className="ws-card-side">
                        {hasCli && (
                          <span
                            className={`badge ${entry?.detected ? "accent" : ""}`}
                            title={entry?.detected ? "TUI 已就绪" : "未检测到 TUI"}
                          >
                            TUI
                          </span>
                        )}
                        {hasDesktop && (
                          <span
                            className={`badge ${entry?.desktop_app_present ? "accent" : ""}`}
                            title={entry?.desktop_app_present ? `已检测到 ${entry?.desktop_app ?? "桌面应用"}` : "未检测到桌面应用"}
                          >
                            桌面端
                          </span>
                        )}
                        {!hasCli && !hasDesktop && (
                          <span className="badge" title="仅同步历史会话">
                            仅同步
                          </span>
                        )}
                      </div>
                    </header>

                    <div className="ws-card-body agent-card-body">
                      <div className="agent-card-status-line">
                        <Icon name="terminal" />
                        <span className="small truncate" title={formatCliStatus(agent, entry)}>
                          {formatCliStatus(agent, entry)}
                        </span>
                      </div>
                      <div className="agent-card-status-line muted">
                        <Icon name="desktop" />
                        <span className="small truncate" title={hasDesktop ? `${entry?.desktop_app}（${entry?.desktop_app_present ? "已检测到" : "未检测到"}）` : "未配置桌面应用"}>
                          {hasDesktop
                            ? `${entry?.desktop_app}（${entry?.desktop_app_present ? "已检测到" : "未检测到"}）`
                            : "未配置桌面应用"}
                        </span>
                      </div>
                      <div className="board-stats">
                        <span title="会话">
                          <Icon name="chat" />
                          {sessionCounts[agent] ?? 0}<span>会话</span>
                          <span className="sr-only">{sessionCounts[agent] ?? 0} 个会话</span>
                        </span>
                      </div>
                    </div>

                    <footer className="ws-card-meta agent-card-footer">
                      <span className="muted small">
                        {agentSources.length === 0
                          ? "未配置来源目录"
                          : `${agentSources.length} 个来源目录`}
                      </span>
                      <div className="ws-card-actions agent-card-actions" onClick={(e) => e.stopPropagation()}>
                        <button
                          type="button"
                          className="btn small ghost icon-button"
                          disabled={running}
                          onClick={() => void handleScanAgent(agent)}
                          aria-label={`增量同步 ${AGENT_TOOL_LABELS[agent]}`}
                          title={`增量同步 ${AGENT_TOOL_LABELS[agent]}`}
                        >
                          <Icon name="refresh" />
                        </button>
                        {hasCli && entry?.detected && (
                          <button
                            type="button"
                            className="btn small ghost icon-button"
                            onClick={() => navigate({ view: "new-session", agent })}
                            aria-label={`使用 ${AGENT_TOOL_LABELS[agent]} 新建会话`}
                            title={`使用 ${AGENT_TOOL_LABELS[agent]} 新建会话`}
                          >
                            <Icon name="plus" />
                          </button>
                        )}
                      </div>
                    </footer>
                  </article>
                );
              })}
            </div>
          ) : (
            <div className="agent-list" key="agents-list">
              {visibleAgents.map((agent) => {
                const entry = toolStatus?.[agent];
                const agentSources = sources.filter((s) => s.agent === agent);
                const hasCli = Boolean(entry?.terminal_cli);
                const hasDesktop = Boolean(entry?.desktop_app);

                return (
                  <article
                    key={`list-${agent}`}
                    id={`agent-card-${agent}`}
                    className="agent-list-row agent-card"
                    aria-label={`查看 ${AGENT_TOOL_LABELS[agent]} 运行工具详情`}
                  >
                    <button
                      type="button"
                      className="agent-open"
                      aria-label={`查看 ${AGENT_TOOL_LABELS[agent]} 运行工具详情`}
                      onClick={() => navigate({ view: "agent-tools", agent })}
                    >
                      <span className="agent-list-title" title={AGENT_TOOL_LABELS[agent]}>
                        <AgentToolIcon agent={agent} size={16} />
                        <span>{AGENT_TOOL_LABELS[agent]}</span>
                        {hasCli && (
                          <span
                            className={`badge ${entry?.detected ? "accent" : ""}`}
                            title={entry?.detected ? "TUI 已就绪" : "未检测到 TUI"}
                          >
                            TUI
                          </span>
                        )}
                        {hasDesktop && (
                          <span
                            className={`badge ${entry?.desktop_app_present ? "accent" : ""}`}
                            title={entry?.desktop_app_present ? `已检测到 ${entry?.desktop_app ?? "桌面应用"}` : "未检测到桌面应用"}
                          >
                            桌面端
                          </span>
                        )}
                        {!hasCli && !hasDesktop && (
                          <span className="badge" title="仅同步历史会话">
                            仅同步
                          </span>
                        )}
                      </span>
                      <span className="agent-list-meta">
                        <span>{formatCliStatus(agent, entry)}</span>
                        <span>·</span>
                        <span>
                          {hasDesktop
                            ? `${entry?.desktop_app}（${entry?.desktop_app_present ? "已检测到" : "未检测到"}）`
                            : "未配置桌面应用"}
                        </span>
                        <span>·</span>
                        <span>{sessionCounts[agent] ?? 0} 个会话</span>
                        <span>·</span>
                        <span>
                          {agentSources.length === 0
                            ? "未配置来源目录"
                            : `${agentSources.length} 个来源目录`}
                        </span>
                      </span>
                    </button>
                    <div className="agent-list-actions" onClick={(e) => e.stopPropagation()}>
                      <button
                        type="button"
                        className="btn small ghost icon-button"
                        disabled={running}
                        onClick={() => void handleScanAgent(agent)}
                        aria-label={`增量同步 ${AGENT_TOOL_LABELS[agent]}`}
                        title={`增量同步 ${AGENT_TOOL_LABELS[agent]}`}
                      >
                        <Icon name="refresh" />
                      </button>
                      {hasCli && entry?.detected && (
                        <button
                          type="button"
                          className="btn small ghost icon-button"
                          onClick={() => navigate({ view: "new-session", agent })}
                          aria-label={`使用 ${AGENT_TOOL_LABELS[agent]} 新建会话`}
                          title={`使用 ${AGENT_TOOL_LABELS[agent]} 新建会话`}
                        >
                          <Icon name="plus" />
                        </button>
                      )}
                    </div>
                  </article>
                );
              })}
            </div>
          )}

          <ObjectSearchFeedback search={search} />
          {toolStatus !== null && visibleAgents.length === 0 && !search.pending && !search.error && (
            <div className="card muted small" style={{ textAlign: "center", padding: "36px 20px" }}>
              {searchQuery.trim() ? `未找到匹配「${searchQuery}」的 运行工具。` : "未找到匹配的 运行工具。"}
            </div>
          )}
        </div>
      </div>

      {/* 全量同步确认 Modal */}
      {reingestTarget && (
        <Modal title="全量同步" onClose={() => setReingestTarget(null)}>
          <p className="small" style={{ marginTop: 0 }}>
            将从头重新同步 <span className="mono">{reingestTarget.path}</span> 的全部会话文件。
          </p>
          <p className="small" style={{ color: "var(--text-secondary)" }}>
            未变化的消息、会话、任务关联和已有 Context 将保留。
            <strong>完整读取成功后，将清理已失效的旧消息</strong>；读取或解析失败时保留上次可靠的消息结果。
          </p>
          <DialogActions>
            <button className="btn" onClick={() => setReingestTarget(null)}>
              取消
            </button>
            <button className="btn primary" onClick={() => void handleConfirmReingest()}>
              全量同步
            </button>
          </DialogActions>
        </Modal>
      )}
    </div>
  );
}
