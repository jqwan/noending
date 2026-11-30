import "../../components/pickerControl.css";
import CustomSelect from "../../components/CustomSelect";
import { useEffect, useRef, useState } from "react";
import { api } from "../../api";
import { showToast } from "../../components/Toast";
import Icon from "../../components/Icon";
import AgentToolIcon from "../../components/AgentToolIcon";
import { AGENT_TOOL_LABELS, type AgentRuntimeOverrides, type ExtractionSettings } from "../../types";
import { useAgentRuntime } from "../agent-tools/useAgentRuntime";
import { NATIVE_RUNTIME } from "../agent-tools/RuntimeFields";
import RuntimePopover from "../sessions/RuntimePopover";
import { extractionSettingsResource } from "./settingsResources";

const EXTRACTION_TOOLS = ["codex", "claude_code", "pi", "antigravity", "none"] as const;

export default function ContextSettings() {
  const settings = extractionSettingsResource.useValue("settings") ?? null;
  const [error, setError] = useState("");
  const [attempt, setAttempt] = useState(0);
  const [saving, setSaving] = useState(false);
  const savingRef = useRef(false);
  const active = useRef(true);

  const currentTool = settings?.tool === "none" ? "codex" : (settings?.tool ?? "codex");

  const runtime = useAgentRuntime(currentTool, Boolean(settings && settings.tool !== "none"));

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

  const applySettings = async (next: ExtractionSettings) => {
    if (savingRef.current) return;
    savingRef.current = true;
    setSaving(true);
    setError("");
    try {
      const saved = await api.setExtractionSettings(next);
      extractionSettingsResource.set("settings", saved);
    } catch (e) {
      if (active.current) setError(String(e));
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
          <div className="extraction-controls-row">
            <div className="extraction-control-group">
              <span className="extraction-control-label">运行工具</span>
              <CustomSelect ariaLabel="运行工具" value={settings.tool} disabled={saving}
                options={EXTRACTION_TOOLS.map(tool => ({
                  value: tool,
                  label: tool === "none" ? "停用后台提取" : AGENT_TOOL_LABELS[tool],
                  icon: tool === "none" ? "minus" : <AgentToolIcon agent={tool} size={16} />,
                }))}
                onChange={tool => void handleToolChange(tool as ExtractionSettings["tool"])} />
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
          </div>

          {settings.tool === "none" && (
            <div className="muted small">
              已停用后台提取，当前会话仍可通过提取技能更新摘要。
            </div>
          )}

          {(error || (settings.tool !== "none" && runtime.error)) && (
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
