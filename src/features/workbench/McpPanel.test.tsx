import { act, cleanup, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import McpPanel from "./McpPanel";

const invoke = vi.hoisted(() => vi.fn());
vi.mock("@tauri-apps/api/core", () => ({ invoke }));
const board = "a".repeat(20), ref = "b".repeat(20);
const base = { appId: "app", panelId: "p", active: true, onCite: vi.fn(), onTarget: vi.fn() };
const seed = { html: "<p>demo</p>", live: true, session: "private" };
const citation = "Excalidraw Live · " + board + " · " + ref;

function frame() { return screen.getByTitle("MCP 应用") as HTMLIFrameElement; }
async function send(method: string, params = {}, source = frame().contentWindow, origin = "null") {
  await act(async () => {
    window.dispatchEvent(new MessageEvent("message", {
      source, origin, data: { jsonrpc: "2.0", id: 7, method, params },
    }));
  });
}
const sync = (action: string, id = board) => send("tools/call", {
  name: "board_sync", arguments: { request: JSON.stringify({ board: id, action }) },
});
const cite = (text = citation) => send("ui/update-model-context", { content: [{ type: "text", text }] });
async function initialize() {
  await waitFor(() => expect(frame().srcdoc).toContain("demo"));
  await send("ui/initialize");
  await send("ui/notifications/initialized");
}

beforeEach(() => {
  vi.stubGlobal("ResizeObserver", class { observe() {} disconnect() {} });
  invoke.mockImplementation(async (_, { request }) => {
    if (request.op === "open") return seed;
    if (request.op === "call") return { content: [{ type: "text", text: JSON.stringify({ ref }) }] };
  });
});
afterEach(() => { cleanup(); vi.unstubAllGlobals(); vi.resetAllMocks(); });

describe("MCP panel", () => {
  it("keeps the frame isolated and ignores foreign frames, origins and non-UI calls", async () => {
    render(<McpPanel {...base} />);
    await initialize();
    expect(frame().getAttribute("sandbox")).toBe("allow-scripts allow-downloads");
    expect(frame().srcdoc).toContain("connect-src 'none'");
    expect(frame().srcdoc).not.toContain("private");
    await send("tools/call", { name: "board_sync" }, window);
    await send("tools/call", { name: "board_sync" }, frame().contentWindow, "https://another.test");
    await send("tools/call", { name: "open_board" });
    await send("ui/open-link", { url: "https://another.test" });
    expect(invoke).toHaveBeenCalledTimes(1);
    await sync("init");
    expect(invoke).toHaveBeenLastCalledWith("panel_mcp", { request: expect.objectContaining({
      session: "private", panel_id: "p", name: "board_sync",
    }) });
  });

  it("only forwards the current panel's freshly issued reference once", async () => {
    const view = render(<McpPanel {...base} />);
    await initialize();
    await sync("init");
    expect(base.onTarget).toHaveBeenCalledWith(board);
    await cite();
    await sync("ref");
    await cite("arbitrary content");
    expect(base.onCite).not.toHaveBeenCalled();
    await cite();
    await cite();
    expect(base.onCite.mock.calls).toEqual([[citation]]);
    await sync("ref");
    await sync("init", "c".repeat(20));
    await cite();
    expect(base.onTarget).toHaveBeenLastCalledWith("c".repeat(20));
    await sync("init");
    view.rerender(<McpPanel {...base} active={false} />);
    await sync("ref");
    await cite();
    expect(base.onCite).toHaveBeenCalledTimes(1);
    view.unmount();
    expect(invoke).toHaveBeenLastCalledWith("panel_mcp", { request: { op: "close", panel_id: "p", session: "private" } });
  });

  it("retains the local editor after a disconnect until the user retries", async () => {
    render(<McpPanel {...base} />);
    await initialize();
    await sync("init");
    invoke.mockRejectedValueOnce(new Error("closed"));
    await sync("sync");
    expect(screen.getByRole("alert").textContent).toContain("先导出");
    expect(frame().srcdoc).toContain("demo");
    expect(frame().style.visibility).toBe("visible");
    expect(base.onTarget).toHaveBeenLastCalledWith("");
    await act(async () => screen.getByRole("button", { name: "重新连接" }).click());
    await initialize();
    expect(screen.queryByRole("alert")).toBeNull();
  });

  it("closes a late connection without delivering it to the new panel", async () => {
    let finish!: (value: typeof seed) => void;
    invoke.mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }));
    const view = render(<McpPanel {...base} />);
    await waitFor(() => expect(invoke).toHaveBeenCalledTimes(1));
    view.rerender(<McpPanel {...base} panelId="other" target={board} />);
    await initialize();
    await act(async () => finish({ ...seed, session: "late", html: "old" }));
    expect(frame().srcdoc).toContain("demo");
    expect(invoke).toHaveBeenCalledWith("panel_mcp", { request: { op: "close", panel_id: "p", session: "late" } });
  });
});
