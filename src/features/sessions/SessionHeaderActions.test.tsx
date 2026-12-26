import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { api } from "../../api";
import type { OperationStatus } from "../../types";
import SessionHeaderActions, { DesktopContinueButton } from "./SessionHeaderActions";
import { clearReadResources } from "../../hooks/readResource";
import ToastHost from "../../components/Toast";
vi.mock("../../api", () => ({ api: {
  getOperationStatus: vi.fn(), refreshSession: vi.fn(), getToolStatus: vi.fn().mockResolvedValue({}),
  continueSessionDesktop: vi.fn(), launchExternalResume: vi.fn(),
} }));
afterEach(() => { cleanup(); clearReadResources(); vi.clearAllMocks(); });
const View = () => <SessionHeaderActions sessionId="one" agent="pi" sourceKind="jsonl" title="测试" archived={false} onChanged={vi.fn()} />;
it("retains desktop availability across pages until a fresh AgentTool status arrives", async () => {
  vi.mocked(api.getToolStatus).mockResolvedValue({ codex: { desktop_app_present: false, desktop_app: "Codex" } } as never);
  const first = render(<DesktopContinueButton sessionId="one" agent="codex" archived={false} />);
  await waitFor(() => expect(screen.getByRole("button")).toHaveProperty("disabled", true));
  first.unmount();
  let finish!: (value: Awaited<ReturnType<typeof api.getToolStatus>>) => void;
  vi.mocked(api.getToolStatus).mockReturnValue(new Promise(resolve => { finish = resolve; }));
  render(<DesktopContinueButton sessionId="one" agent="codex" archived={false} />);
  expect(screen.getByRole("button")).toHaveProperty("disabled", true);
  await act(async () => { finish({ codex: { desktop_app_present: true } } as never); });
  expect(screen.getByRole("button")).toHaveProperty("disabled", false);
});

it("disables both desktop entry points while ChatGPT is opening and lets the user retry a failed open", async () => {
  let fail!: (error: Error) => void;
  let finish!: (value: Awaited<ReturnType<typeof api.continueSessionDesktop>>) => void;
  vi.mocked(api.continueSessionDesktop)
    .mockReturnValueOnce(new Promise((_, reject) => { fail = reject; }))
    .mockReturnValueOnce(new Promise(resolve => { finish = resolve; }));
  render(<>
    <DesktopContinueButton sessionId="one" agent="codex" archived={false} toolStatus={null} />
    <DesktopContinueButton sessionId="other" agent="codex" archived={false} toolStatus={null} label="打开另一条会话" />
  </>);
  const first = screen.getByRole("button", { name: "在桌面应用中继续" });
  const second = screen.getByRole("button", { name: "打开另一条会话" });
  fireEvent.click(first);
  expect(first.getAttribute("aria-busy")).toBe("true");
  expect(second).toHaveProperty("disabled", true);
  fireEvent.click(first);
  fireEvent.click(second);
  expect(api.continueSessionDesktop).toHaveBeenCalledTimes(1);
  expect(api.continueSessionDesktop).toHaveBeenCalledWith("one");
  await act(async () => { fail(new Error("Launch Services failed")); });
  expect(first).toHaveProperty("disabled", false);
  expect(second).toHaveProperty("disabled", false);
  fireEvent.click(second);
  expect(api.continueSessionDesktop).toHaveBeenLastCalledWith("other");
  await act(async () => { finish({ uri: "codex://fixture", note: "已打开" }); });
  expect(first).toHaveProperty("disabled", false);
  expect(second).toHaveProperty("disabled", false);
});

it("restores the desktop continue button quietly when the user cancels the restart prompt", async () => {
  vi.mocked(api.continueSessionDesktop).mockResolvedValueOnce(null)
    .mockResolvedValueOnce({ uri: "codex://fixture", note: "已打开" });
  const { container } = render(<>
    <DesktopContinueButton sessionId="one" agent="codex" archived={false} toolStatus={null} />
    <ToastHost />
  </>);
  const button = screen.getByRole("button", { name: "在桌面应用中继续" });
  await act(async () => { fireEvent.click(button); });
  expect(button).toHaveProperty("disabled", false);
  expect(container.querySelector(".toast-host")).toBeNull();

  await act(async () => { fireEvent.click(button); });
  expect(screen.getByText("已打开")).toBeTruthy();
});
it("runs the desktop action before dismissing its menu and returning focus", async () => {
  vi.mocked(api.getOperationStatus).mockResolvedValue([]);
  vi.mocked(api.getToolStatus).mockResolvedValue({ codex: { desktop_app_present: true } } as never);
  const order: string[] = [];
  vi.mocked(api.continueSessionDesktop).mockImplementationOnce(async () => { order.push("open"); return null; });
  render(<SessionHeaderActions sessionId="one" agent="codex" sourceKind="codex_rollout" title="测试" archived={false} onChanged={vi.fn()} />);
  const more = screen.getByRole("button", { name: "更多操作" });
  fireEvent.click(more);
  const desktop = screen.getByRole("menuitem", { name: "在桌面应用中继续" });
  await waitFor(() => expect(desktop).toHaveProperty("disabled", false));
  more.addEventListener("focus", () => order.push("focus"));
  await act(async () => { desktop.click(); });
  expect(order).toEqual(["open", "focus"]);
  expect(api.continueSessionDesktop).toHaveBeenCalledWith("one");
  expect(screen.queryByRole("menu")).toBeNull();
});

it("keeps external resume locked across menu reopen and allows retry after failure", async () => {
  vi.mocked(api.getOperationStatus).mockResolvedValue([]);
  let fail!: (error: Error) => void;
  vi.mocked(api.launchExternalResume).mockReturnValueOnce(new Promise((_, reject) => { fail = reject; }));
  render(<><View /><ToastHost /></>);
  const more = screen.getByRole("button", { name: "更多操作" });
  const external = () => screen.getByRole("menuitem", { name: "在外部终端中继续" });
  fireEvent.click(more);
  fireEvent.click(external());
  fireEvent.click(more);
  expect(external()).toHaveProperty("disabled", true);
  fireEvent.click(external());
  expect(api.launchExternalResume).toHaveBeenCalledTimes(1);
  await act(async () => { fail(new Error("会话已占用")); });
  screen.getByText(/会话已占用/);
  expect(external()).toHaveProperty("disabled", false);
});

it("keeps a queued synchronization disabled after acceptance and remount, then restores it when the worker finishes", async () => {
  let operations: OperationStatus[] = [];
  vi.mocked(api.getOperationStatus).mockImplementation(async () => operations);
  vi.mocked(api.refreshSession).mockImplementation(async () => {
    operations = [{id:"queued",kind:"sync",state:"queued",targets:[{kind:"session",id:"one"}],agent:null}];
    return {queued:true};
  });
  const first = render(<View />);
  fireEvent.click(screen.getByRole("button", { name: "更多操作" }));
  const button = screen.getByRole("menuitem",{name:"增量同步"});
  await waitFor(() => expect(button).toHaveProperty("disabled",false));
  fireEvent.click(button);
  expect(screen.queryByRole("menu")).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "更多操作" }));
  const queued = screen.getByRole("menuitem", { name: "增量同步" });
  await waitFor(() => expect(queued.title).toBe("排队同步中…"));
  expect(queued).toHaveProperty("disabled",true);
  expect(queued.textContent).toContain("排队同步中");
  const more = screen.getByRole("button", { name: "更多操作" });
  expect(more.querySelector(".spinning")).toBeNull();
  expect(more).toHaveProperty("disabled", false);
  expect(screen.getByRole("menuitem", { name: "归档" })).toHaveProperty("disabled", false);
  fireEvent.click(queued);
  expect(api.refreshSession).toHaveBeenCalledTimes(1);
  first.unmount();
  render(<View />);
  fireEvent.click(screen.getByRole("button", { name: "更多操作" }));
  const resumed = screen.getByRole("menuitem",{name:"增量同步"});
  await waitFor(() => expect(resumed.title).toBe("排队同步中…"));
  expect(resumed).toHaveProperty("disabled",true);
  operations = [{...operations[0],state:"running"}];
  await act(async () => { window.dispatchEvent(new Event("focus")); });
  await waitFor(() => expect(resumed.title).toBe("同步中…"));
  operations = [];
  await act(async () => { window.dispatchEvent(new Event("focus")); });
  await waitFor(() => expect(resumed).toHaveProperty("disabled",false));
});

it("does not release a submitted sync button based on a status read started before submission",async()=>{
  let operations:OperationStatus[]=[];
  vi.mocked(api.getOperationStatus).mockImplementation(async()=>operations);
  vi.mocked(api.refreshSession).mockImplementation(async()=>{
    operations=[{id:"queued",kind:"sync",state:"queued",targets:[{kind:"session",id:"one"}],agent:null}];
    return {queued:true};
  });
  render(<View/>);
  fireEvent.click(screen.getByRole("button", { name: "更多操作" }));
  const button=screen.getByRole("menuitem",{name:"增量同步"});
  await waitFor(()=>expect(button).toHaveProperty("disabled",false));
  let release!:(value:OperationStatus[])=>void;
  vi.mocked(api.getOperationStatus).mockImplementationOnce(()=>new Promise(resolve=>{release=resolve;}));
  act(()=>{window.dispatchEvent(new Event("focus"));});
  fireEvent.click(button);
  await waitFor(()=>expect(api.refreshSession).toHaveBeenCalledWith("one"));
  await act(async()=>{release([]);});
  fireEvent.click(screen.getByRole("button", { name: "更多操作" }));
  const queued = screen.getByRole("menuitem", { name: "增量同步" });
  expect(queued).toHaveProperty("disabled",true);
  await waitFor(()=>expect(queued.title).toBe("排队同步中…"));
});
