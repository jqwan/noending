import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { StrictMode } from "react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import PanelTerminal from "./PanelTerminal";

type Request = { op: string; panel_id: string; cwd?: string; lease?: string; data?: string; restart?: boolean };
const invoke = vi.hoisted(() => vi.fn());
vi.mock("@tauri-apps/api/core", () => ({ invoke }));
vi.mock("../../api", () => ({ api: {} }));
vi.mock("../sessions/terminalPresentation", () => ({ terminalOptions: () => ({}) }));
vi.mock("../sessions/terminalTheme", () => ({ readTerminalTheme: () => ({}), observeTerminalTheme: () => () => {} }));
vi.mock("../sessions/terminalKeyboard", () => ({ isMacTerminal: () => false, connectTerminalKeyboard: () => () => {} }));
vi.mock("@xterm/xterm", () => ({
  Terminal: class {
    options = {};
    unicode = {};
    textarea = document.createElement("textarea");
    loadAddon() {}
    open(el: HTMLElement) { el.appendChild(this.textarea); }
    onData(send: (data: string) => void) {
      this.textarea.oninput = () => send(this.textarea.value);
      return { dispose() {} };
    }
    onBinary() { return { dispose() {} }; }
    write(bytes: Uint8Array, done: () => void) {
      this.textarea.value += new TextDecoder().decode(bytes);
      done();
    }
    dispose() { this.textarea.remove(); }
  },
}));

function calls(op: string): Request[] {
  return invoke.mock.calls.map(([, args]) => args.request).filter(r => r.op === op);
}
const idle = { data: "", offset: 0, exit: null };
beforeEach(() => {
  vi.stubGlobal("ResizeObserver", class { observe() {} disconnect() {} });
  invoke.mockImplementation(async (_, { request: r }: { request: Request }) => {
    if (r.op === "term_open") return { lease: "lease-" + r.panel_id, replay: 0 };
    if (r.op === "term_read") return idle;
  });
});
afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
  invoke.mockReset();
});

it("requires a local directory and opens only a visible panel without taking focus", async () => {
  const view = render(<PanelTerminal panelId="a" cwd="" active />);
  expect(screen.getByRole("alert").textContent).toContain("本机目录");
  view.rerender(<PanelTerminal panelId="a" cwd="/a" active={false} />);
  await act(async () => {});
  expect(calls("term_open")).toHaveLength(0);
  const panel = (active: boolean) => <StrictMode><PanelTerminal panelId="a" cwd="/a" active={active} /></StrictMode>;
  view.rerender(panel(true));
  await waitFor(() => expect(calls("term_read")).toHaveLength(1));
  expect(calls("term_open")).toHaveLength(1);
  const input = screen.getByRole("textbox", { name: "独立终端输入" });
  expect(document.activeElement).not.toBe(input);
  fireEvent.input(input, { target: { value: "pwd" } });
  await waitFor(() => expect(calls("term_write")).toMatchObject([{ data: "pwd", lease: "lease-a" }]));
  view.rerender(panel(false));
  fireEvent.input(input, { target: { value: "hidden" } });
  view.rerender(panel(true));
  await act(async () => {});
  expect(calls("term_write")).toHaveLength(1);
  expect(calls("term_open")).toHaveLength(1);
  window.dispatchEvent(new Event("pagehide"));
  expect(calls("term_release")).toHaveLength(1);
  view.unmount();
  expect(calls("term_release")).toMatchObject([{ panel_id: "a", lease: "lease-a" }]);
});

it("releases a late open against its own panel and never sends it the new input", async () => {
  let finish!: (v: unknown) => void;
  invoke.mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }));
  const view = render(<PanelTerminal panelId="old" cwd="/old" active />);
  await waitFor(() => expect(calls("term_open")).toHaveLength(1));
  view.rerender(<PanelTerminal panelId="new" cwd="/new" active />);
  await waitFor(() => expect(calls("term_read")[0]?.panel_id).toBe("new"));
  await act(async () => { finish({lease:"late",replay:0}); });
  expect(calls("term_release")).toMatchObject([{ panel_id: "old", lease: "late" }]);
  fireEvent.input(screen.getByRole("textbox"), { target: { value: "new" } });
  await waitFor(() => expect(calls("term_write")).toMatchObject([{ panel_id: "new", lease: "lease-new" }]));
});

it("shows final bytes and exit status, restarting only on request", async () => {
  invoke.mockResolvedValueOnce({ lease: "first", replay: 0 })
    .mockResolvedValueOnce({ data: btoa("last"), offset: 4, exit: 7 });
  render(<PanelTerminal panelId="x" cwd="/x" active />);
  expect((await screen.findByRole("alert")).textContent).toContain("7");
  expect(screen.getByDisplayValue("last")).toBeTruthy();
  expect(calls("term_open")).toHaveLength(1);
  fireEvent.click(screen.getByRole("button", { name: "重新启动" }));
  await waitFor(() => expect(calls("term_open")[1]?.restart).toBe(true));
  expect(calls("term_release")[0].lease).toBe("first");
});
