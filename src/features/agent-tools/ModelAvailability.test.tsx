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
    disabled: [],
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
  expect(await screen.findByText("暂无可尝试模型")).toBeTruthy();
  expect(screen.getByRole("progressbar", { name: "Codex 5h 剩余比例" })).toHaveProperty("value", 23);
  fireEvent.click(screen.getByRole("button", { name: /Codex · 派工模型/ }));
  fireEvent.click(screen.getByText("可用性与额度"));
  expect(screen.getAllByText("额度已用完")).toHaveLength(2);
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
  fireEvent.click(screen.getByRole("button", { name: /派工模型/ }));
  fireEvent.click(screen.getByText("可用性与额度"));
  expect(screen.getByText("额度受限")).toBeTruthy();
});

it("keeps list priority ahead of availability state", async () => {
  const result = availability("pi", ["unknown", "ready", "available"].map(model => ({ model, provider: null })));
  result.choices[0].state = "unknown";
  result.choices[1].state = "ready";
  vi.mocked(api.getModelAvailability).mockResolvedValue(result);
  render(<ModelAvailabilityTool agent="pi" />);
  expect(await screen.findByText("unknown")).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: /派工模型/ }));
  expect(screen.getAllByRole("button", { name: /^上移 / }).map(button => button.getAttribute("aria-label")))
    .toEqual(["上移 unknown", "上移 ready", "上移 available"]);
});

it("keeps a dirty candidate draft through quota refresh and explicitly saves its order", async () => {
  const initial = availability("codex", [{ model: "alpha", provider: null }, { model: "beta", provider: null }]);
  const refreshed = availability("codex", [{ model: "server-value", provider: null }]);
  const saved = availability("codex", [{ model: "beta", provider: null }, { model: "gamma", provider: null }]);
  vi.mocked(api.getModelAvailability).mockResolvedValueOnce(initial).mockResolvedValueOnce(refreshed);
  vi.mocked(api.setDispatchModels).mockResolvedValue(saved);
  render(<ModelAvailabilityTool agent="codex" />);
  await waitFor(() => expect(api.getModelAvailability).toHaveBeenCalledWith("codex", false));
  fireEvent.click(screen.getByRole("button", { name: /Codex · 派工模型/ }));

  fireEvent.click(screen.getByRole("button", { name: "上移 beta" }));
  fireEvent.click(screen.getByRole("button", { name: "从模型目录添加" }));
  fireEvent.click(await screen.findByRole("option", { name: "Gamma" }));
  fireEvent.click(screen.getByRole("button", { name: "移出优先级 alpha" }));
  expect(screen.getByRole("button", { name: "下移 beta" })).toBeTruthy();
  expect(screen.getByRole("button", { name: "上移 gamma" })).toBeTruthy();
  expect(screen.getByText("有未保存更改")).toBeTruthy();

  fireEvent.click(screen.getByRole("button", { name: "刷新 Codex 模型可用性" }));
  await waitFor(() => expect(api.getModelAvailability).toHaveBeenCalledWith("codex", true));
  expect(screen.getByRole("button", { name: "下移 beta" })).toBeTruthy();
  expect(screen.getByRole("button", { name: "上移 gamma" })).toBeTruthy();
  expect(api.setDispatchModels).not.toHaveBeenCalled();

  fireEvent.click(screen.getByRole("button", { name: "保存派工模型" }));
  await waitFor(() => expect(api.setDispatchModels).toHaveBeenCalledWith("codex", [
    { model: "beta", provider: null }, { model: "gamma", provider: null },
  ], []));
  expect(screen.queryByText("有未保存更改")).toBeNull();
});

it("allows Pi to add a manual model with an optional provider and keeps empty models as follow-default", async () => {
  vi.mocked(api.getModelAvailability).mockResolvedValue(availability("pi"));
  vi.mocked(api.setDispatchModels).mockResolvedValue(availability("pi", [{ model: "custom", provider: "my-provider" }]));
  render(<ModelAvailabilityTool agent="pi" />);
  await waitFor(() => expect(api.getModelAvailability).toHaveBeenCalledWith("pi", false));
  fireEvent.click(screen.getByRole("button", { name: /Pi · 派工模型/ }));
  expect(await screen.findByText("当前跟随工具默认模型。")).toBeTruthy();
  expect(api.setDispatchModels).not.toHaveBeenCalled();
  fireEvent.click(screen.getByRole("button", { name: "手动添加模型" }));
  fireEvent.change(screen.getByRole("textbox", { name: "手动模型名称" }), { target: { value: "custom" } });
  fireEvent.change(screen.getByRole("textbox", { name: "手动模型供应商" }), { target: { value: "my-provider" } });
  fireEvent.click(screen.getByRole("button", { name: "添加手动模型" }));
  expect(screen.getByRole("button", { name: "移出优先级 custom" })).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: "保存派工模型" }));
  await waitFor(() => expect(api.setDispatchModels).toHaveBeenCalledWith("pi", [{ model: "custom", provider: "my-provider" }], []));
  vi.mocked(api.setDispatchModels).mockResolvedValue(availability("pi"));
  fireEvent.click(screen.getByRole("button", { name: /Pi · 派工模型/ }));
  fireEvent.click(screen.getByRole("button", { name: "跟随工具默认" }));
  fireEvent.click(screen.getByRole("button", { name: "保存派工模型" }));
  await waitFor(() => expect(api.setDispatchModels).toHaveBeenLastCalledWith("pi", [], []));
});

it("disables outside priority, filters additions, preserves drafts on refresh and restores without reordering", async () => {
  const initial = availability("codex");
  vi.mocked(api.getModelAvailability).mockResolvedValue(initial);
  vi.mocked(api.setDispatchModels).mockImplementation(async (agent, models, disabled) => ({ ...availability(agent, models), disabled }));
  render(<ModelAvailabilityTool agent="codex" />);
  fireEvent.click(await screen.findByRole("button", { name: /Codex · 派工模型/ }));
  const summary = screen.getByText("已禁用模型");
  expect((summary.closest("details") as HTMLDetailsElement).open).toBe(false);
  fireEvent.click(summary);
  fireEvent.click(screen.getByRole("button", { name: "选择要禁用的模型" }));
  fireEvent.click(await screen.findByRole("option", { name: "Gamma" }));
  expect(screen.getByRole("button", { name: "恢复 gamma" })).toBeTruthy();
  expect(screen.getByText(/工具默认型号无法确认时将跳过自动派工/)).toBeTruthy();
  expect(screen.getByRole("button", { name: "从模型目录添加" })).toHaveProperty("disabled", true);
  fireEvent.click(screen.getByRole("button", { name: "手动添加模型" }));
  fireEvent.change(screen.getByRole("textbox", { name: "手动模型名称" }), { target: { value: " gamma " } });
  fireEvent.click(screen.getByRole("button", { name: "添加手动模型" }));
  expect(screen.getByText("该模型已禁用，请先恢复。")).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: "刷新 Codex 模型可用性" }));
  await waitFor(() => expect(api.getModelAvailability).toHaveBeenCalledWith("codex", true));
  expect(screen.getByRole("button", { name: "恢复 gamma" })).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: "保存派工模型" }));
  await waitFor(() => expect(api.setDispatchModels).toHaveBeenCalledWith("codex", [], [{ model: "gamma", provider: null }]));
  expect(screen.getByText("已禁用 1")).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: /Codex · 派工模型/ }));
  fireEvent.click(screen.getByText("已禁用模型 · 1"));
  fireEvent.click(screen.getByRole("button", { name: "恢复 gamma" }));
  expect(screen.queryByRole("button", { name: "上移 gamma" })).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "从模型目录添加" }));
  expect(await screen.findByRole("option", { name: "Gamma" })).toBeTruthy();
});

it("distinguishes Pi providers and treats an empty disabled provider as all providers", async () => {
  const models = [{ model: "shared", provider: "one" }, { model: "shared", provider: "two" }];
  vi.mocked(api.getModelAvailability).mockResolvedValue(availability("pi", models));
  vi.mocked(api.setDispatchModels).mockImplementation(async (agent, ordered, disabled) => ({ ...availability(agent, ordered), disabled }));
  render(<ModelAvailabilityTool agent="pi" />);
  fireEvent.click(await screen.findByRole("button", { name: /Pi · 派工模型/ }));
  fireEvent.click(screen.getAllByRole("button", { name: "禁用 shared" })[0]);
  expect(screen.getAllByRole("button", { name: "上移 shared" })).toHaveLength(1);
  expect(screen.getByRole("button", { name: "恢复 shared · one" })).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: "手动添加模型" }));
  fireEvent.change(screen.getByRole("textbox", { name: "手动模型名称" }), { target: { value: "shared" } });
  fireEvent.click(screen.getByRole("button", { name: "禁用手动模型" }));
  expect(screen.queryByRole("button", { name: "上移 shared" })).toBeNull();
  expect(screen.queryByRole("button", { name: "恢复 shared · one" })).toBeNull();
  expect(screen.getByText("shared · 全部供应商")).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: "手动添加模型" }));
  fireEvent.change(screen.getByRole("textbox", { name: "手动模型名称" }), { target: { value: "shared" } });
  fireEvent.change(screen.getByRole("textbox", { name: "手动模型供应商" }), { target: { value: "two" } });
  fireEvent.click(screen.getByRole("button", { name: "添加手动模型" }));
  expect(screen.getByText("该模型已禁用，请先恢复。")).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: "保存派工模型" }));
  await waitFor(() => expect(api.setDispatchModels).toHaveBeenCalledWith("pi", [], [{ model: "shared", provider: null }]));
});
