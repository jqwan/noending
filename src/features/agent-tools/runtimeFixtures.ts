import type { AgentTool, AgentRuntimeSettings, AgentToolStatusEntry } from "../../types";
/** Deterministic mock of the backend settings contract, used by UI regressions. */
export function runtimeFixture(agent: AgentTool = "codex"): AgentRuntimeSettings {
  return {
    agent, detected: true, executable: `/bin/${agent}`, version: "test",
    overrides: { model: "saved-model", provider: null, effort: "high" },
    capabilities: { model: "discoverable", provider: agent === "pi" ? "discoverable" : "unsupported", effort: "suggested" },
    models: [], model_source: "not_loaded", effort_levels: ["low", "high"], warnings: [],
  };
}

export function toolStatus(name: string, options: Partial<AgentToolStatusEntry> = {}): AgentToolStatusEntry {
  return {
    name, detected: !!options.executable, executable: null, version: null,
    terminal_cli: !!options.executable, launch_enabled: true,
    desktop_app: null, desktop_app_present: !!options.desktop_app,
    ...options,
  };
}
