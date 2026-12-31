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

  it("accepts explicit updates from a generic app after handshake, only while active", async () => {
    invoke.mockResolvedValueOnce({ ...seed, live: false });
    const view = render(<McpPanel {...base} />);
    await waitFor(() => expect(frame().srcdoc).toContain("demo"));
    const post = vi.spyOn(frame().contentWindow!, "postMessage");
    await cite("too early");
    await initialize();
    expect(post).toHaveBeenCalledWith(expect.objectContaining({
      result: expect.objectContaining({ hostCapabilities: expect.objectContaining({ updateModelContext: { text: {} } }) }),
    }), "*");
    expect(base.onCite).not.toHaveBeenCalled();
    await cite("A1:D20");
    await send("ui/update-model-context", {
      structuredContent: { doc: "daily", range: "B1:D8" },
      content: [{ type: "text", text: "重复的文字版本" }],
    });
    expect(base.onCite.mock.calls).toEqual([
      ["A1:D20", "private"], ['{"doc":"daily","range":"B1:D8"}', "private"],
    ]);
    view.rerender(<McpPanel {...base} active={false} />);
    await cite("hidden");
    expect(base.onCite).toHaveBeenCalledTimes(2);
  });

  it("rejects foreign, invalid and oversized updates and keeps navigation separate from citations", async () => {
    const view = render(<McpPanel {...base} />);
    await initialize();
    const params = { content: [{ type: "text", text: "bad" }] };
    await send("ui/update-model-context", params, window);
    await send("ui/update-model-context", params, frame().contentWindow, "https://another.test");
    await send("ui/update-model-context", { content: [{ type: "image", data: "..." }] });
    await send("ui/update-model-context", { structuredContent: { nested: { access_token: "secret" } } });
    await cite("  ");
    await cite("汉".repeat(5500));
    await sync("init");
    expect(base.onTarget).toHaveBeenCalledWith(board);
    expect(base.onCite).not.toHaveBeenCalled();
    await cite();
    expect(base.onCite.mock.calls).toEqual([[citation, "private"]]);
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
    await cite();
    expect(base.onCite).not.toHaveBeenCalled();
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
