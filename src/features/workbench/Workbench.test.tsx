import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { usePanelReferences } from "./references";
import { webAddress, type Tab, type ToolApp } from "./model";
import { viewState } from "../../hooks/useViewState";
import { DetailLayout, DetailPanelProvider, DetailPanelToggle } from "../../components/DetailLayout";
import { fileSelection } from "./FileCitation";

const ipc = vi.hoisted(() => vi.fn());
vi.mock("@tauri-apps/api/core", async (real) => ({
  ...(await real<typeof import("@tauri-apps/api/core")>()),
  invoke: ipc,
}));
vi.mock("@tauri-apps/api/event", () => ({ listen: async () => () => {} }));

const tabs = new Map<string, Tab[]>();
const apps: ToolApp[] = [];
let revision = 1;
function Page({ id }: { id: string }) {
  const refs = usePanelReferences(id);
  return (
    <DetailPanelProvider sessionId={id} kind="terminal">
      <DetailPanelToggle />
      <output>{refs.items.map((item) => item.text).join("")}</output>
      <DetailLayout panel={<span>信箱</span>}>正文</DetailLayout>
    </DetailPanelProvider>
  );
}
beforeEach(() => {
  viewState.clear();
  localStorage.clear();
  tabs.clear();
  apps.length = 0;
  ipc.mockReset().mockImplementation(async (name, { request: r }) => {
    if (name === "panel_window") return false;
    if (name === "panel_runtime") return { url: "http://127.0.0.1:61317/" };
    if (name !== "workbench") throw Error("unexpected " + name);
    const panels = tabs.get(r.session_id) ?? [];
    let id;
    if (r.op === "panel_open") {
      id = "p" + ++revision;
      panels.push({ ...r.panel, id });
      tabs.set(r.session_id, panels);
    }
    if (r.op === "panel_update") {
      Object.assign(panels.find((p) => p.id === r.panel.id)!, r.panel);
      revision++;
    }
    return structuredClone({ apps, panels, id, revision });
  });
});
afterEach(() => {
  cleanup();
  viewState.clear();
  localStorage.clear();
});

it("opens in the originating session only and drops the automatic reference when hidden", async () => {
  const page = render(<Page id="a" />);
  const emit = (sessionId: string) =>
    act(async () => {
      window.dispatchEvent(
        new CustomEvent("ne-panel-open", { detail: { sessionId, url: "https://example.org/demo" } })
      );
    });
  await emit("b");
  expect(tabs.size).toBe(0);
  await emit("a");
  const frame = await waitFor(() => {
    const f = document.querySelector('iframe[title="example.org"]');
    expect(f).toBeTruthy();
    return f!;
  });
  expect(frame.getAttribute("sandbox")).not.toContain("allow-same-origin");
  expect(screen.getByRole("status").textContent).toContain("https://example.org");
  expect(screen.getByRole("status").textContent).not.toContain("/demo");
  fireEvent.click(screen.getByRole("button", { name: "收起详情栏" }));
  expect(screen.getByRole("status").textContent).toBe("");
  fireEvent.click(screen.getByRole("button", { name: "展开详情栏" }));
  expect(document.querySelector("iframe")).toBe(frame);
  page.rerender(<Page id="b" />);
  expect(document.querySelector("iframe")).toBeNull();
  expect(screen.getByRole("status").textContent).toBe("");
  page.rerender(<Page id="a" />);
  await waitFor(() => expect(document.querySelector("iframe")?.title).toBe("example.org"));
});

it("opens a new trusted app on selection without a second prompt or a background launch", async () => {
  apps.push({ id: "local", name: "预览", trusted: true, kind: "static", directory: "/sample" });
  tabs.set("new", [{ id: "p1", title: "预览", app_id: "local", kind: "app" }]);
  render(<Page id="new" />);
  const tab = await screen.findByTitle("预览");
  expect(ipc.mock.calls.some(([name]) => name === "panel_runtime")).toBe(false);
  fireEvent.click(tab);
  await waitFor(() => expect(document.querySelector("iframe")?.src).toBe("http://127.0.0.1:61317/"));
  expect(screen.queryByText("信任并打开")).toBeNull();
  expect(ipc.mock.calls.some(([, args]) => args.request?.op === "app_trust")).toBe(false);
});

it("keeps revoked apps stopped until explicitly approved again", async () => {
  apps.push({
    id: "demo",
    name: "测试应用",
    trusted: false,
    kind: "service",
    directory: "/sample",
    start: ["node", "start.js"],
    url: "http://127.0.0.1:{port}/",
  });
  tabs.set("x", [{ id: "p2", title: "测试应用", app_id: "demo", kind: "app" }]);
  render(<Page id="x" />);
  const tab = await screen.findByTitle("测试应用");
  expect(screen.queryByText("信任并打开")).toBeNull();
  fireEvent.click(tab);
  expect(await screen.findByText("信任并打开")).toBeTruthy();
  expect(screen.getByText(/start.js/)).toBeTruthy();
  expect(ipc.mock.calls.some(([name]) => name === "panel_runtime")).toBe(false);
  fireEvent.click(screen.getByText("信任并打开"));
  await waitFor(() =>
    expect(ipc).toHaveBeenCalledWith("workbench", {
      request: { session_id: "x", op: "app_trust", trusted: true, id: "demo", revision },
    })
  );
});

it("accepts a local URL from the picker, rejects unsafe addresses and persists a pin", async () => {
  for (const url of [
    "https://example.org/a?access_token=ignored",
    "file:///tmp/a",
    "javascript:alert(1)",
    "https://user:secret@example.org",
    "http://tauri.localhost/",
  ])
    expect(webAddress(url)).toBeNull();
  render(<Page id="a" />);
  fireEvent.click(screen.getByLabelText("打开工具或应用"));
  const field = screen.getByLabelText("查找工具");
  fireEvent.change(field, { target: { value: "localhost:5173" } });
  fireEvent.keyDown(field, { key: "Enter" });
  await waitFor(() => expect(document.querySelector("iframe")?.getAttribute("src")).toBe("http://localhost:5173/"));
  fireEvent.click(screen.getByLabelText("标签操作"));
  fireEvent.click(screen.getByText("固定标签"));
  await waitFor(() => expect(tabs.get("a")?.[0].pinned).toBe(true));
});

it("rejects a selection extending outside the current file", () => {
  const { container } = render(
    <>
      <div className="project-files-content" data-citation="a.ts">
        first
      </div>
      <div>other</div>
    </>
  );
  const range = document.createRange();
  range.selectNodeContents(container.firstChild!);
  const selected = window.getSelection()!;
  selected.removeAllRanges();
  selected.addRange(range);
  expect(fileSelection(container)).toBe("a.ts\nfirst");
  range.setEndAfter(container.lastChild!);
  expect(fileSelection(container)).toBe("");
  selected.removeAllRanges();
});
