import { act, cleanup, fireEvent, render, screen, within, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import SessionSchedules from "./SessionSchedules";
import ScheduleTemplateDetailView from "./ScheduleTemplateDetailView";
import { removedTargets } from "../../app/removedTargets";
import { sessionSchedules } from "./resources";
import TemplateBoard from "../agents/TemplateBoard";
import Router, { prepareRouteModule } from "../../app/Router";
import { viewState } from "../../hooks/useViewState";
import { api } from "../../api";
import { clearReadResources } from "../../hooks/readResource";
import type { ScheduleDefinition, SessionSchedule } from "../../types";

vi.mock("../../api", () => ({
  api: {
    getSessionTerminalStates: vi.fn(),
    listSessionSchedules: vi.fn(),
    saveSessionSchedule: vi.fn(),
    setSessionScheduleEnabled: vi.fn(),
    triggerSessionSchedule: vi.fn(),
    listScheduleTemplates: vi.fn(),
    previewSchedule: vi.fn(),
    saveScheduleTemplate: vi.fn(),
    deleteScheduleTemplate: vi.fn(),
  },
}));
vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn(async () => () => {}) }));
const draft: ScheduleDefinition = {
  name: "每日检查",
  description: "请查收本次会话的来信",
  frequency: { kind: "interval", minutes: 30 },
};
beforeEach(() => {
  clearReadResources();
  localStorage.clear();
  viewState.clear();
  vi.clearAllMocks();
  vi.mocked(api.previewSchedule).mockReset();
  vi.mocked(api.getSessionTerminalStates).mockResolvedValue({ s: { available: true, reason: null } });
  vi.mocked(api.listScheduleTemplates).mockResolvedValue([{ id: "template", shortcut: "ne-t-012345abcdef", definition: draft }]);
  vi.mocked(api.listSessionSchedules).mockResolvedValue([]);
});
afterEach(() => {
  cleanup();
  removedTargets.scheduleTemplates.delete("template");
});

it("applies a template from a collapsed card and lets the user edit the prompt and set one occurrence", async () => {
  const rows: SessionSchedule[] = [];
  vi.mocked(api.listSessionSchedules).mockImplementation(async () => [...rows]);
  vi.mocked(api.saveSessionSchedule).mockImplementation(
    async (_session, _id, definition) => {
      if ("kind" in definition) throw new Error("Expected a prompt instruction");
      rows.push({
        id: "instance",
        definition,
        next_at: 2000000000,
        last_at: null,
        last_result: null,
        finished: false,
      });
    },
  );
  render(<SessionSchedules sessionId="s" />);
  const card = screen.getByRole("button", { name: "指令" });
  fireEvent.click(card);
  expect(card.getAttribute("aria-expanded")).toBe("false");
  fireEvent.click(await screen.findByRole("button", { name: "从模板添加指令" }));
  const next = screen.getByRole("button", { name: "填入草稿" });
  expect(next).toHaveProperty("disabled", true);
  fireEvent.click(await screen.findByRole("radio", { name: "每日检查" }));
  const preview = screen.getByRole("region", { name: "模板提示词内容" });
  expect(within(preview).getByText(draft.description)).toBeTruthy();
  const search = screen.getByRole("textbox", { name: "搜索指令模板" });
  fireEvent.change(search, { target: { value: "没有这条" } });
  expect(next).toHaveProperty("disabled", true);
  fireEvent.change(search, { target: { value: "查收" } });
  fireEvent.click(next);
  const dialog = within(await screen.findByRole("dialog", { name: "添加指令" }));
  expect(api.saveSessionSchedule).not.toHaveBeenCalled();
  expect(dialog.getByLabelText("提示词")).toHaveProperty("value", draft.description);
  expect(dialog.getByLabelText("间隔（分钟）")).toHaveProperty("value", "30");
  expect(dialog.queryByRole("checkbox", { name: "启用指令" })).toBeNull();
  fireEvent.change(dialog.getByLabelText("提示词"), { target: { value: "只复核已分配的事项" } });
  fireEvent.click(dialog.getByRole("button", { name: /重复频率/ }));
  fireEvent.click(screen.getByRole("option", { name: "单次触发" }));
  fireEvent.change(dialog.getByLabelText(/开始时间/), { target: { value: "2099-07-28T10:30" } });
  expect(dialog.queryByLabelText(/间隔（分钟）/)).toBeNull();
  fireEvent.click(dialog.getByRole("button", { name: "添加到会话" }));
  await waitFor(() => expect(screen.queryByRole("dialog", { name: "添加指令" })).toBeNull());
  fireEvent.click(await screen.findByRole("button", { name: "指令（1）" }));
  await screen.findByRole("region", { name: "会话指令" });
  expect(api.saveSessionSchedule).toHaveBeenCalledWith(
    "s",
    null,
    {
      name: draft.name,
      description: "只复核已分配的事项",
      frequency: { kind: "once", at: Date.parse("2099-07-28T10:30") / 1000 },
    },
  );
  expect(api.saveScheduleTemplate).not.toHaveBeenCalled();
});

it("keeps an overdue instruction pausable and clears its waiting message on pause", async () => {
  let next: number | null = 1700000000;
  vi.mocked(api.listSessionSchedules).mockImplementation(async () => [{
    id: "waiting", definition: { ...draft, frequency: { kind: "once", at: 1700000000 } },
    next_at: next, last_at: 1700000001, last_result: "等待投递：该工具的 NoEnding 官方插件已停用", finished: false,
  }]);
  vi.mocked(api.setSessionScheduleEnabled).mockImplementation(async () => { next = null; });
  render(<SessionSchedules sessionId="s" />);
  await screen.findByText(/等待投递/);
  expect(screen.queryByText(/已结束|下次/)).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: `暂停${draft.name}` }));
  await screen.findByText(/已暂停/);
  expect(screen.queryByText(/等待投递/)).toBeNull();
});

it("toggles an instruction before its delete button without opening the editor", async () => {
  let row: SessionSchedule = {
    id: "instance", definition: draft, next_at: 2000000000,
    last_at: null, last_result: null, finished: false,
  };
  const finished = { ...row, id: "finished", definition: { ...draft, name: "已结束的指令" },
    next_at: null, finished: true };
  const manual = { ...row, id: "manual", definition: { ...draft, name: "按需复核", frequency: null }, next_at: null };
  vi.mocked(api.listSessionSchedules).mockImplementation(async () => [row, finished, manual]);
  vi.mocked(api.setSessionScheduleEnabled).mockImplementation(async (_session, _id, enabled) => {
    row = { ...row, next_at: enabled ? 2000000000 : null };
  });
  render(<SessionSchedules sessionId="s" />);
  const pause = await screen.findByRole("button", { name: `暂停${draft.name}` });
  const remove = screen.getByRole("button", { name: `删除${draft.name}` });
  expect(pause.nextElementSibling).toBe(remove);
  expect(screen.getByRole("button", { name: "启用已结束的指令" })).toHaveProperty("disabled", true);
  vi.mocked(api.triggerSessionSchedule).mockResolvedValue("已投递");
  expect(screen.getByText("手动触发")).toBeTruthy();
  expect(screen.queryByRole("button", { name: "启用按需复核" })).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "立即触发一次：按需复核" }));
  await waitFor(() => expect(api.triggerSessionSchedule).toHaveBeenCalledWith("s", "manual"));
  fireEvent.click(screen.getByRole("button", { name: "立即触发一次：已结束的指令" }));
  await waitFor(() => expect(api.triggerSessionSchedule).toHaveBeenCalledWith("s", "finished"));
  fireEvent.click(pause);
  const enable = await screen.findByRole("button", { name: `启用${draft.name}` });
  expect(screen.getByText(/已暂停/)).toBeTruthy();
  fireEvent.click(enable);
  await screen.findByRole("button", { name: `暂停${draft.name}` });
  expect(api.setSessionScheduleEnabled).toHaveBeenNthCalledWith(1, "s", "instance", false);
  expect(api.setSessionScheduleEnabled).toHaveBeenNthCalledWith(2, "s", "instance", true);
  expect(api.saveSessionSchedule).not.toHaveBeenCalled();
  expect(screen.queryByRole("dialog")).toBeNull();
});

it("sets a custom monthly template with visual controls and previews it before saving", async () => {
  vi.mocked(api.previewSchedule).mockRejectedValueOnce("无法识别规则").mockResolvedValue(2000000000);
  const navigate = vi.fn();
  const board = render(<TemplateBoard tab="schedule-templates" navigate={navigate} />);
  fireEvent.click(await screen.findByRole("button", { name: "每日检查" }));
  const route = { view: "schedule-template", templateId: "template", initialTitle: draft.name } as const;
  expect(navigate).toHaveBeenCalledWith(route);
  expect(screen.queryByRole("dialog")).toBeNull();
  board.unmount();
  await prepareRouteModule(route);
  render(<Router route={route} actionSeq={0} navigate={vi.fn()} goBack={vi.fn()} />);
  expect(await screen.findByRole("heading", { name: "每日检查" })).toBeTruthy();
  expect(screen.getByText(draft.description)).toBeTruthy();
  expect(screen.getByText("ne-t-012345abcdef")).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: "编辑指令模板" }));
  fireEvent.click(screen.getByRole("button", { name: /重复频率/ }));
  fireEvent.click(screen.getByRole("option", { name: "自定义重复" }));
  expect(screen.queryByLabelText("重复规则（RRULE）")).toBeNull();
  await screen.findByText("无法识别规则");
  expect((screen.getByRole("button", { name: "保存" }) as HTMLButtonElement).disabled).toBe(true);
  fireEvent.change(screen.getByLabelText("重复间隔"), { target: { value: "2" } });
  fireEvent.click(screen.getByRole("button", { name: /^每月规则/ }));
  fireEvent.click(screen.getByRole("option", { name: "按星期" }));
  fireEvent.click(screen.getByRole("button", { name: /^第几个星期/ }));
  fireEvent.click(screen.getByRole("option", { name: "最后一个" }));
  fireEvent.click(screen.getByRole("button", { name: /^星期几/ }));
  fireEvent.click(screen.getByRole("option", { name: "周五" }));
  fireEvent.click(screen.getByRole("button", { name: /^结束条件/ }));
  fireEvent.click(screen.getByRole("option", { name: "重复指定次数" }));
  fireEvent.change(screen.getByLabelText("重复次数"), { target: { value: "3" } });
  fireEvent.change(screen.getByLabelText("触发时间"), { target: { value: "14:30" } });
  await screen.findByText(/下次触发/);
  const rule = "FREQ=MONTHLY;INTERVAL=2;BYDAY=-1FR;BYHOUR=14;BYMINUTE=30;COUNT=3";
  expect(api.previewSchedule).toHaveBeenLastCalledWith({ kind: "custom", rule, start: expect.any(Number) });
  fireEvent.click(screen.getByRole("button", { name: "保存" }));
  await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  expect(api.saveScheduleTemplate).toHaveBeenCalledWith(
    "template",
    expect.objectContaining({ frequency: { kind: "custom", rule, start: expect.any(Number) } }),
  );
});

it.each([
  { rule: "RRULE:FREQ=MONTHLY;BYMONTHDAY=1;BYHOUR=9;BYMINUTE=0", graphic: true },
  { rule: "FREQ=MONTHLY;BYDAY=MO,TU,WE,TH,FR;BYSETPOS=-1;WKST=SU", graphic: false },
])("preserves a saved custom rule and its exact start when editing the prompt ($graphic)", async ({ rule, graphic }) => {
  const frequency = { kind: "custom" as const, rule, start: 2_000_000_013 };
  vi.mocked(api.previewSchedule).mockResolvedValue(2_000_000_100);
  vi.mocked(api.saveSessionSchedule).mockResolvedValue(undefined);
  vi.mocked(api.listSessionSchedules).mockResolvedValue([{
    id: "instance", definition: { ...draft, frequency },
    next_at: 2_000_000_100, last_at: null, last_result: null, finished: false,
  }]);
  render(<SessionSchedules sessionId="s" />);
  fireEvent.click(await screen.findByRole("button", { name: /^每日检查/ }));
  const form = within(screen.getByRole("dialog", { name: "编辑指令" }));
  if (graphic) {
    expect(form.getByLabelText("触发时间")).toHaveProperty("value", "09:00");
    expect(form.queryByLabelText("重复规则（RRULE）")).toBeNull();
  } else {
    expect(form.getByLabelText("重复规则（RRULE）")).toHaveProperty("value", rule);
    expect(form.queryByLabelText("触发时间")).toBeNull();
  }
  fireEvent.change(form.getByLabelText("提示词"), { target: { value: "核对进度" } });
  await form.findByText(/下次触发/);
  fireEvent.click(form.getByRole("button", { name: "保存" }));
  expect(api.saveSessionSchedule).toHaveBeenCalledWith(
    "s", "instance", { ...draft, description: "核对进度", frequency },
  );
  await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
});

it("shows why scheduling is unavailable and enables creation after the terminal can resume", async () => {
  vi.mocked(api.getSessionTerminalStates).mockResolvedValue({ s: { available: false, reason: "源文件缺失" } });
  render(<SessionSchedules sessionId="s" />);
  await screen.findByText("源文件缺失");
  expect(screen.getByRole("button", { name: "新建指令" })).toHaveProperty("disabled", true);
  expect(screen.getByRole("button", { name: "从模板添加指令" })).toHaveProperty("disabled", true);
  vi.mocked(api.getSessionTerminalStates).mockResolvedValue({ s: { available: true, reason: null } });
  await act(async () => { fireEvent.focus(window); });
  const add = screen.getByRole("button", { name: "新建指令" });
  expect(add).toHaveProperty("disabled", false);
  vi.mocked(api.saveSessionSchedule).mockResolvedValue(undefined);
  fireEvent.click(add);
  const dialog = within(screen.getByRole("dialog", { name: "新建指令" }));
  const timed = dialog.getByRole("checkbox", { name: "定时触发" });
  expect(timed).toHaveProperty("checked", false);
  expect(dialog.queryByRole("button", { name: /重复频率/ })).toBeNull();
  fireEvent.click(timed);
  fireEvent.click(dialog.getByRole("button", { name: /重复频率/ }));
  fireEvent.click(screen.getByRole("option", { name: "单次触发" }));
  fireEvent.change(dialog.getByLabelText(/开始时间/), { target: { value: "" } });
  expect(dialog.getByLabelText(/开始时间/)).toHaveProperty("required", true);
  fireEvent.click(timed);
  fireEvent.change(dialog.getByLabelText("名称"), { target: { value: "复核进度" } });
  fireEvent.change(dialog.getByLabelText("提示词"), { target: { value: "检查当前进度" } });
  fireEvent.click(dialog.getByRole("button", { name: "保存" }));
  await waitFor(() => expect(api.saveSessionSchedule).toHaveBeenCalledWith(
    "s", null, { name: "复核进度", description: "检查当前进度", frequency: null },
  ));
});

it("filters templates by frequency and supports name sorting in list view", async () => {
  vi.mocked(api.listScheduleTemplates).mockResolvedValue([
    { id: "z", definition: { ...draft, name: "Zulu" } },
    { id: "a", definition: { ...draft, name: "Alpha" } },
    { id: "once", definition: { ...draft, name: "Alpha once", frequency: { kind: "once", at: 2000000000 } } },
  ]);
  render(<TemplateBoard tab="schedule-templates" navigate={vi.fn()} />);
  await screen.findByRole("button", { name: "Zulu" });
  fireEvent.click(screen.getByRole("button", { name: "筛选" }));
  fireEvent.click(screen.getByRole("menuitemcheckbox", { name: "固定间隔" }));
  fireEvent.keyDown(document, { key: "Escape" });
  expect(screen.queryByRole("button", { name: "Alpha once" })).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: /排序/ }));
  fireEvent.click(screen.getByRole("menuitemradio", { name: "名称" }));
  fireEvent.click(screen.getByRole("button", { name: "列表视图" }));
  const list = within(screen.getByRole("region", { name: "指令模板列表" }));
  expect(list.getAllByRole("button").map(row => row.getAttribute("aria-label"))).toEqual(["Alpha", "Zulu"]);
  fireEvent.click(screen.getByRole("button", { name: "清除筛选" }));
  expect(list.getByRole("button", { name: "Alpha once" })).toBeTruthy();
  fireEvent.change(screen.getByRole("textbox", { name: "搜索指令模板" }), { target: { value: "z" } });
  expect(list.getAllByRole("button").map(row => row.getAttribute("aria-label"))).toEqual(["Zulu"]);
});

it("copies the edited draft into an independent template without saving the session", async () => {
  vi.mocked(api.listSessionSchedules).mockResolvedValue([{
    id: "instance", definition: { ...draft, task_id: "task" },
    next_at: 2000000000, last_at: null, last_result: null, finished: false,
  }]);
  render(<SessionSchedules sessionId="s" />);
  fireEvent.click(await screen.findByRole("button", { name: /^每日检查/ }));
  const editor = within(screen.getByRole("dialog", { name: "编辑指令" }));
  const prompt = editor.getByRole("textbox", { name: "提示词" });
  fireEvent.change(prompt, { target: { value: "暂未保存的提示词" } });
  expect(api.listScheduleTemplates).not.toHaveBeenCalled();
  const saveCopy = editor.getByRole("button", { name: "另存为模板" });
  saveCopy.focus();
  fireEvent.click(saveCopy);
  const title = { name: "另存为模板" };
  expect(screen.getByRole("dialog", title)).toBeTruthy();
  fireEvent.keyDown(document, { key: "Escape" });
  expect(screen.queryByRole("dialog", title)).toBeNull();
  expect(prompt).toHaveProperty("value", "暂未保存的提示词");
  expect(document.activeElement).toBe(saveCopy);
  expect(api.saveScheduleTemplate).not.toHaveBeenCalled();
  fireEvent.click(saveCopy);
  const copy = within(screen.getByRole("dialog", title));
  expect(copy.getByLabelText("提示词")).toHaveProperty("value", "暂未保存的提示词");
  fireEvent.change(copy.getByLabelText("名称"), { target: { value: "独立模板" } });
  vi.mocked(api.saveScheduleTemplate).mockResolvedValue("new-template");
  fireEvent.click(copy.getByRole("button", { name: "保存模板" }));
  await waitFor(() => expect(screen.queryByRole("dialog", title)).toBeNull());
  expect(api.saveScheduleTemplate).toHaveBeenCalledWith(null, {
    ...draft, name: "独立模板", description: "暂未保存的提示词",
  });
  expect(api.saveSessionSchedule).not.toHaveBeenCalled();
  expect(vi.mocked(api.saveScheduleTemplate).mock.calls[0][1]).not.toHaveProperty("task_id");
  expect(editor.getByLabelText("名称")).toHaveProperty("value", draft.name);
  expect(prompt).toHaveProperty("value", "暂未保存的提示词");
});

it("deletes only the template and leaves the copied session instruction available", async () => {
  const instruction = {
    id: "copy", definition: { ...draft, name: "会话专用" }, next_at: 2000000000,
    last_at: null, last_result: null, finished: false,
  };
  sessionSchedules.set("s", [instruction]);
  vi.mocked(api.deleteScheduleTemplate).mockImplementation(async () => {
    vi.mocked(api.listScheduleTemplates).mockResolvedValue([]);
  });
  render(<ScheduleTemplateDetailView templateId="template" />);
  fireEvent.click(await screen.findByRole("button", { name: "删除指令模板" }));
  expect(screen.queryByRole("button", { name: "同步到所有应用" })).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "确认删除模板" }));
  await screen.findByText("此指令模板已移除");
  expect(api.deleteScheduleTemplate).toHaveBeenCalledWith("template");
  expect(sessionSchedules.get("s")).toEqual([instruction]);
  expect(api.saveSessionSchedule).not.toHaveBeenCalled();
});
