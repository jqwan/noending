import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { api } from "../../api";
import type { AgentRuntimeDiscovery, AgentTool, DispatchModel, ModelAvailability } from "../../types";
import { ModelAvailabilityTool } from "./ModelAvailability";

vi.mock("./useAgentRuntime", () => ({ useAgentRuntime: () => ({ options: catalog }) }));
vi.mock("../../api", () => ({ api: { getModelAvailability: vi.fn(), setDispatchModels: vi.fn() } }));

const catalog: AgentRuntimeDiscovery = {
  model_source: "dynamic",
  models: [{ id: "gamma", display_name: "Gamma", provider: null, supported_efforts: [] }],
  effort_levels: [],
  capabilities: { model: "discoverable", provider: "discoverable", effort: "unsupported" },
  warnings: [],
};

function availability(agent: AgentTool, models: DispatchModel[] = []): ModelAvailability {
  return {
    agent,
    models,
    choices: models.map(model => ({ model: model.model, provider: model.provider, state: "available", reason: null })),
    quotas: [],
    checked_at: 1_798_000_000,
    note: null,
  };
}

beforeEach(() => { vi.resetAllMocks(); });
afterEach(cleanup);

it("shows the specific model state, reason and quota remaining/reset data", async () => {
  vi.mocked(api.getModelAvailability).mockResolvedValue({
    ...availability("codex", [{ model: "example", provider: null }]),
    choices: [{ model: "example", provider: null, state: "unavailable", reason: "额度已用完" }],
    quotas: [{ group: "Codex", window: "5h", remaining_percent: 23, remaining_count: 4,
      reset_at: 1_798_000_000, model: "example", allowed: false }],
  });
  render(<ModelAvailabilityTool agent="codex" />);
  expect(await screen.findByText("不可用")).toBeTruthy();
  expect(screen.getByText("额度已用完")).toBeTruthy();
  expect(screen.getByRole("progressbar", { name: "Codex 5h 剩余比例" })).toHaveProperty("value", 23);
  fireEvent.click(screen.getByRole("button", { name: /Codex · 派工候选模型/ }));
  expect(screen.getByText(/剩余 23% · 4 · 重置/)).toBeTruthy();
});

it("summarizes the first eligible candidate and keeps the full list available", async () => {
  const state = availability("codex", ["blocked", "fallback"].map(model => ({ model, provider: null })));
  state.choices[0].state = "unavailable";
  state.choices[0].reason = "额度受限";
  state.choices[1].state = "unknown";
  vi.mocked(api.getModelAvailability).mockResolvedValue(state);
  render(<ModelAvailabilityTool agent="codex" />);
  expect(await screen.findByText("fallback")).toBeTruthy();
  expect(screen.queryByText("额度受限")).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: /派工候选模型/ }));
  expect(screen.getByText("额度受限")).toBeTruthy();
});

it.each([
  { state: "available", label: "可用" },
  { state: "ready", label: "已就绪" },
] as const)("prefers the first $state candidate over lower states without reordering the editor", async ({ state, label }) => {
  const result = availability("pi", ["unknown", "lower", "first", "second"].map(model => ({ model, provider: null })));
  result.choices[0].state = "unknown";
  result.choices[1].state = state === "ready" ? "unavailable" : "ready";
  result.choices[2].state = result.choices[3].state = state;
  result.choices[2].reason = result.note = "状态说明";
  vi.mocked(api.getModelAvailability).mockResolvedValue(result);
  render(<ModelAvailabilityTool agent="pi" />);
  expect(await screen.findByText("first")).toBeTruthy();
  expect(screen.getByText(label)).toBeTruthy();
  expect(screen.getAllByText("状态说明")).toHaveLength(1);
  fireEvent.click(screen.getByRole("button", { name: /派工候选模型/ }));
  expect(screen.getAllByRole("button", { name: /^上移 / }).map(button => button.getAttribute("aria-label")))
    .toEqual(["上移 unknown", "上移 lower", "上移 first", "上移 second"]);
});

it("keeps a dirty candidate draft through quota refresh and explicitly saves its order", async () => {
  const initial = availability("codex", [{ model: "alpha", provider: null }, { model: "beta", provider: null }]);
  const refreshed = availability("codex", [{ model: "server-value", provider: null }]);
  const saved = availability("codex", [{ model: "beta", provider: null }, { model: "gamma", provider: null }]);
  vi.mocked(api.getModelAvailability).mockResolvedValueOnce(initial).mockResolvedValueOnce(refreshed);
  vi.mocked(api.setDispatchModels).mockResolvedValue(saved);
  render(<ModelAvailabilityTool agent="codex" />);
  await waitFor(() => expect(api.getModelAvailability).toHaveBeenCalledWith("codex", false));
  fireEvent.click(screen.getByRole("button", { name: /Codex · 派工候选模型/ }));

  fireEvent.click(screen.getByRole("button", { name: "上移 beta" }));
  fireEvent.click(screen.getByRole("button", { name: "从模型目录添加" }));
  fireEvent.click(await screen.findByRole("option", { name: "Gamma" }));
  fireEvent.click(screen.getByRole("button", { name: "删除 alpha" }));
  expect(screen.getByRole("button", { name: "下移 beta" })).toBeTruthy();
  expect(screen.getByRole("button", { name: "上移 gamma" })).toBeTruthy();
  expect(screen.getByText("有未保存更改")).toBeTruthy();

  fireEvent.click(screen.getByRole("button", { name: "刷新 Codex 模型可用性" }));
  await waitFor(() => expect(api.getModelAvailability).toHaveBeenCalledWith("codex", true));
  expect(screen.getByRole("button", { name: "下移 beta" })).toBeTruthy();
  expect(screen.getByRole("button", { name: "上移 gamma" })).toBeTruthy();
  expect(api.setDispatchModels).not.toHaveBeenCalled();

  fireEvent.click(screen.getByRole("button", { name: "保存候选模型" }));
  await waitFor(() => expect(api.setDispatchModels).toHaveBeenCalledWith("codex", [
    { model: "beta", provider: null }, { model: "gamma", provider: null },
  ]));
  expect(screen.queryByText("有未保存更改")).toBeNull();
});

it("allows Pi to add a manual model with an optional provider and keeps empty models as follow-default", async () => {
  vi.mocked(api.getModelAvailability).mockResolvedValue(availability("pi"));
  vi.mocked(api.setDispatchModels).mockResolvedValue(availability("pi", [{ model: "custom", provider: "my-provider" }]));
  render(<ModelAvailabilityTool agent="pi" />);
  await waitFor(() => expect(api.getModelAvailability).toHaveBeenCalledWith("pi", false));
  fireEvent.click(screen.getByRole("button", { name: /Pi · 派工候选模型/ }));
  expect(await screen.findByText("当前跟随工具默认模型。")).toBeTruthy();
  expect(api.setDispatchModels).not.toHaveBeenCalled();
  fireEvent.click(screen.getByRole("button", { name: "手动添加模型" }));
  fireEvent.change(screen.getByRole("textbox", { name: "手动模型名称" }), { target: { value: "custom" } });
  fireEvent.change(screen.getByRole("textbox", { name: "手动模型供应商" }), { target: { value: "my-provider" } });
  fireEvent.click(screen.getByRole("button", { name: "添加手动模型" }));
  expect(screen.getByRole("button", { name: "删除 custom" })).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: "保存候选模型" }));
  await waitFor(() => expect(api.setDispatchModels).toHaveBeenCalledWith("pi", [{ model: "custom", provider: "my-provider" }]));
  vi.mocked(api.setDispatchModels).mockResolvedValue(availability("pi"));
  fireEvent.click(screen.getByRole("button", { name: /Pi · 派工候选模型/ }));
  fireEvent.click(screen.getByRole("button", { name: "跟随工具默认" }));
  fireEvent.click(screen.getByRole("button", { name: "保存候选模型" }));
  await waitFor(() => expect(api.setDispatchModels).toHaveBeenLastCalledWith("pi", []));
});
