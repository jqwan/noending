import "../../components/pickerControl.css";
import CustomSelect, { type CustomSelectProps } from "../../components/CustomSelect";
import PopupMenu, { PopupMenuItem } from "../../components/PopupMenu";
import { useEffect, useRef, useState } from "react";
import { api } from "../../api";
import { showToast } from "../../components/Toast";
import Icon from "../../components/Icon";
import AgentToolIcon from "../../components/AgentToolIcon";
import { AGENT_TOOL_LABELS, type AgentRuntimeOverrides, type ExtractionAgent, type ExtractionSettings } from "../../types";
import { useAgentRuntime } from "../agent-tools/useAgentRuntime";
import { NATIVE_RUNTIME } from "../agent-tools/RuntimeFields";
import RuntimePopover from "../sessions/RuntimePopover";
import ExtractionSessionPicker from "./ExtractionSessionPicker";
import { extractionSettingsResource } from "./settingsResources";

const EXTRACTION_TOOLS = ["codex", "claude_code", "pi", "antigravity", "none"] as const;

export default function ContextSettings() {
  const settings = extractionSettingsResource.useValue("settings") ?? null;
  const [error, setError] = useState("");
  const [attempt, setAttempt] = useState(0);
  const [agents, setAgents] = useState<ExtractionAgent[] | null>(null);
  const [agentsError, setAgentsError] = useState("");
  const [agentsAttempt, setAgentsAttempt] = useState(0);
  const [saving, setSaving] = useState(false);
  const savingRef = useRef(false);
  const [toolMenuOpen, setToolMenuOpen] = useState(false);
  const toolRef = useRef<HTMLDivElement>(null);
  const active = useRef(true);

  const currentTool = settings?.tool === "none" ? "codex" : (settings?.tool ?? "codex");
  const runtime = useAgentRuntime(currentTool, Boolean(settings && !settings.session && settings.tool !== "none"));

  useEffect(() => {
    active.current = true;
    setError("");
    let cancelled = false;
    extractionSettingsResource.revalidate("settings").catch(e => {
      if (!cancelled) setError(String(e));
    });
    return () => {
      cancelled = true;
      active.current = false;
    };
  }, [attempt]);

  useEffect(() => {
    if (!settings || settings.session) return;
    let cancelled = false;
    setAgentsError("");
    api.listExtractionAgents().then(value => {
      if (!cancelled) setAgents(value);
    }).catch(error => {
      if (!cancelled) setAgentsError(String(error));
    });
    return () => { cancelled = true; };
  }, [agentsAttempt, !!settings && !settings.session]);

  useEffect(() => {
    if (!toolMenuOpen) return;
    const handleClickOutside = (e: MouseEvent) => {
      if (toolRef.current && !toolRef.current.contains(e.target as Node)) {
        setToolMenuOpen(false);
      }
    };
    const handleKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        setToolMenuOpen(false);
      }
    };
    document.addEventListener("mousedown", handleClickOutside);
    document.addEventListener("keydown", handleKeyDown);
    return () => {
      document.removeEventListener("mousedown", handleClickOutside);
      document.removeEventListener("keydown", handleKeyDown);
    };
  }, [toolMenuOpen]);

  const applySettings = async (next: ExtractionSettings) => {
    if (savingRef.current) return false;
    savingRef.current = true;
    setSaving(true);
    setError("");
    try {
      const saved = await api.setExtractionSettings(next);
      extractionSettingsResource.set("settings", saved);
      return true;
    } catch (e) {
      if (active.current) setError(String(e));
      return false;
    } finally {
      savingRef.current = false;
      if (active.current) setSaving(false);
    }
  };

  const handleToolChange = async (nextTool: ExtractionSettings["tool"]) => {
    if (!settings || nextTool === settings.tool) return;
    await applySettings({ ...settings, tool: nextTool, runtime: NATIVE_RUNTIME });
  };

  const handleRuntimeChange = async (nextRuntime: AgentRuntimeOverrides) => {
    if (!settings || settings.tool === "none") return;
    await applySettings({ ...settings, runtime: nextRuntime });
  };

  const openDiagnosticsLogs = async () => {
    try {
      await api.openContextExtractionLogs();
      showToast("已打开 Context 更新日志目录");
    } catch (err) {
      console.error(err);
      showToast("无法打开 Context 更新日志目录");
    }
  };

  const toolLabel = !settings
    ? ""
    : settings.tool === "none"
    ? "停用后台提取"
    : (AGENT_TOOL_LABELS[settings.tool] ?? settings.tool);

  const selectedAgentId = settings?.agent_id ?? "";
  const loadingAgents = agents === null && !agentsError;
  const agentOptions: CustomSelectProps["options"] = [
    { value: "", label: "默认提取" },
    ...(agents ?? []).map(agent => ({
      value: agent.id,
      label: agents?.some(other => other.id !== agent.id && other.name === agent.name)
        ? `${agent.name} · ${agent.id.slice(0, 8)}` : agent.name,
      icon: "spark",
    })),
  ];
  if (selectedAgentId && !agentOptions.some(option => option.value === selectedAgentId)) {
    agentOptions.push({
      value: selectedAgentId,
      label: loadingAgents ? "正在读取智能体…" : "所选智能体不可用",
      disabled: true,
    });
  }

  return (
    <section className="ui-section">
      <div className="settings-section-header">
        <div>
          <h3 style={{ display: "flex", alignItems: "center", gap: 8, margin: 0 }}>
            <Icon name="spark" />
            <span>摘要</span>
          </h3>
          <p className="muted small" style={{ margin: "4px 0 0" }}>
            会话、任务与项目摘要的后台提取运行配置与更新诊断。设置自动生效。
          </p>
        </div>
      </div>

      {!settings ? (
        error ? (
          <div role="alert">
            {error}
            <button className="btn small" onClick={() => setAttempt(value => value + 1)}>重试</button>
          </div>
        ) : (
          <p className="muted small" role="status">正在读取提取配置…</p>
        )
      ) : (
        <div className="inset-card extraction-settings-card">
          <ExtractionSessionPicker
            selection={settings.session ?? null}
            disabled={saving}
            onChange={session => applySettings({ ...settings, session })}
          />
          {!settings.session && <div className="extraction-controls-row">
            <div className="extraction-control-group">
              <span className="extraction-control-label">提取 运行工具</span>
              <div
                className={`picker-control new-session-agent has-custom-menu${toolMenuOpen ? " open" : ""}`}
                ref={toolRef}
                onClick={(e) => {
                  if (saving || (e.target as HTMLElement).closest(".picker-menu")) return;
                  setToolMenuOpen((v) => !v);
                }}
                onKeyDown={(e) => {
                  if (saving) return;
                  if (e.key === "Enter" || e.key === " " || e.key === "ArrowDown") {
                    if (!toolMenuOpen) {
                      e.preventDefault();
                      setToolMenuOpen(true);
                    }
                  }
                }}
                tabIndex={0}
                role="button"
                aria-disabled={saving}
                aria-haspopup="menu"
                aria-expanded={toolMenuOpen}
                aria-label={`提取 运行工具：${toolLabel}`}
                title={toolLabel}
              >
                {settings.tool !== "none" ? (
                  <AgentToolIcon agent={settings.tool} size={16} />
                ) : (
                  <Icon name="minus" />
                )}
                <span className="picker-control-label">{toolLabel}</span>
                <Icon name="chevronDown" className="picker-control-chevron" />
                <select
                  aria-label="提取 运行工具"
                  title={toolLabel}
                  value={settings.tool}
                  disabled={saving}
                  onChange={(e) => void handleToolChange(e.target.value as ExtractionSettings["tool"])}
                  tabIndex={-1}
                >
                  {EXTRACTION_TOOLS.map((a) => (
                    <option key={a} value={a}>
                      {a === "none" ? "停用后台提取" : AGENT_TOOL_LABELS[a]}
                    </option>
                  ))}
                </select>

                {toolMenuOpen && (
                  <PopupMenu className="picker-menu dropdown-down" role="menu" aria-label="提取 运行工具 列表" onDismiss={() => setToolMenuOpen(false)}>
                    <div className="picker-menu-list">
                      {EXTRACTION_TOOLS.map((a) => {
                        const isSelected = a === settings.tool;
                        const label = a === "none" ? "停用后台提取" : AGENT_TOOL_LABELS[a];
                        return (
                          <PopupMenuItem selected={isSelected}
                            key={a}
                            type="button"
                            className="picker-menu-item"
                            onClick={() => {
                              void handleToolChange(a);
                              setToolMenuOpen(false);
                            }}
                            title={label}
                          >
                            <span className="menu-item-icon">
                              {a !== "none" ? <AgentToolIcon agent={a} size={16} /> : <Icon name="minus" />}
                            </span>
                            <span className="menu-item-label">{label}</span>

                          </PopupMenuItem>
                        );
                      })}
                    </div>
                  </PopupMenu>
                )}
              </div>
            </div>

            {settings.tool !== "none" && (
              <div className="extraction-control-group">
                <span className="extraction-control-label">模型与推理</span>
                <RuntimePopover
                  agent={settings.tool}
                  runtime={runtime}
                  value={settings.runtime}
                  disabled={saving}
                  direction="down"
                  onChange={handleRuntimeChange}
                />
              </div>
            )}
            <div className="extraction-control-group">
              <span className="extraction-control-label">提取智能体</span>
              <CustomSelect
                ariaLabel="提取智能体"
                className="extraction-select"
                value={selectedAgentId}
                options={agentOptions}
                disabled={saving || loadingAgents}
                onChange={id => {
                  if (id !== selectedAgentId) void applySettings({ ...settings, agent_id: id || null });
                }}
              />
            </div>
          </div>}

          {!settings.session && agentsError && (
            <div role="alert" className="danger small">
              读取提取智能体失败。<button className="btn small" onClick={() => setAgentsAttempt(value => value + 1)}>重试</button>
            </div>
          )}

          {!settings.session && settings.tool === "none" && (
            <div className="muted small">
              已停用后台提取，当前会话仍可通过提取技能更新摘要。
            </div>
          )}

          {(error || (!settings.session && settings.tool !== "none" && runtime.error)) && (
            <p role="alert" className="danger" style={{ margin: 0 }}>
              {error || runtime.error}
            </p>
          )}
        </div>
      )}

      <div className="extraction-subtools">
        <div className="extraction-subtool-card">
          <div className="extraction-subtool-info">
            <span className="extraction-subtool-title">
              <Icon name="terminal" />
              <span>Context 更新诊断</span>
            </span>
            <span className="muted small">记录更新时间、目标与失败阶段，保留 14 天</span>
          </div>
          <button
            type="button"
            className="btn small ghost"
            onClick={openDiagnosticsLogs}
          >
            打开日志目录
          </button>
        </div>
      </div>
    </section>
  );
}
