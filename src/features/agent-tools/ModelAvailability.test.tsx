import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { api } from "../../api";
import type { AgentTool, DispatchModel, ModelAvailability } from "../../types";
import { ModelAvailabilityTool } from "./ModelAvailability";

let notify: (event: {payload:AgentTool}) => void;
vi.mock("@tauri-apps/api/event", () => ({listen: async (_:string, callback: typeof notify) => {
  notify = callback;
  return () => {};
}}));
vi.mock("../../api", () => ({ api: { getModelAvailability: vi.fn() } }));

function availability(agent: AgentTool, models: DispatchModel[] = []): ModelAvailability {
  return {
    agent,
    enabled: true, refreshing: false,
    choices: models.map(model => ({ model: model.model, provider: model.provider, state: "available", reason: null })),
    quotas: [],
    checked_at: Math.floor(Date.now() / 1000),
    note: null,
  };
}

beforeEach(() => { vi.resetAllMocks(); });
afterEach(() => { cleanup(); vi.useRealTimers(); vi.restoreAllMocks(); });

it("shows the specific model state, reason and quota remaining/reset data", async () => {
  vi.mocked(api.getModelAvailability).mockResolvedValue({
    ...availability("codex", [{ model: "example", provider: null }]),
    choices: [{ model: "example", provider: null, state: "unavailable", reason: "额度已用完" }],
    quotas: [{ group: "Codex", window: "5h", remaining_percent: 23, remaining_count: 4,
      reset_at: Math.floor(Date.now() / 1000), model: "example", allowed: false }],
  });
  render(<ModelAvailabilityTool agent="codex" />);
  expect(await screen.findByText("暂无可尝试模型")).toBeTruthy();
  expect(screen.getByRole("progressbar", { name: "Codex 5h 剩余比例" })).toHaveProperty("value", 23);
  fireEvent.click(screen.getByRole("button", { name: /Codex · 模型可用性与额度/ }));
  expect(screen.getAllByText("额度已用完")).toHaveLength(2);
  expect(screen.getByText(/剩余 23% · 4 · 重置/)).toBeTruthy();
});

it("refreshes only visible cards, isolates runtime events and ignores a late snapshot", async () => {
  vi.useFakeTimers();
  const hidden = vi.spyOn(document, "hidden", "get").mockReturnValue(false);
  const snapshot = (model:string) => availability("codex", [{model,provider:null}]);
  const read = vi.mocked(api.getModelAvailability).mockResolvedValue({
    ...snapshot("initial"), checked_at: Math.floor(Date.now() / 1000) - 90,
  });
  const { unmount } = render(<ModelAvailabilityTool agent="codex" />);
  await act(async () => {});
  expect(screen.getByText("initial")).toBeTruthy();
  let finish!: (value: ModelAvailability) => void;
  read.mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }));
  await act(() => vi.advanceTimersByTimeAsync(30_000));
  expect(read).toHaveBeenCalledTimes(2);
  read.mockResolvedValue(snapshot("updated"));
  await act(async () => { notify({payload:"pi"}); notify({payload:"codex"}); });
  await act(async () => { finish(snapshot("stale")); });
  expect(screen.getByText("updated")).toBeTruthy();
  hidden.mockReturnValue(true);
  fireEvent(document, new Event("visibilitychange"));
  await act(async () => { notify({payload:"codex"}); await vi.advanceTimersByTimeAsync(240_000); });
  expect(read).toHaveBeenCalledTimes(3);
  hidden.mockReturnValue(false);
  await act(async () => { fireEvent(document, new Event("visibilitychange")); });
  expect(read).toHaveBeenCalledTimes(4);
  expect(read).toHaveBeenLastCalledWith("codex",false);
  unmount();
  await vi.advanceTimersByTimeAsync(120_000);
  expect(read).toHaveBeenCalledTimes(4);
});
