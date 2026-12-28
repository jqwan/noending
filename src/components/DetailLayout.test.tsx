import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import PageHeader, { PageHeaderHost } from "../layout/PageHeader";
import { viewState } from "../hooks/useViewState";
import { DetailLayout, DetailPanelProvider } from "./DetailLayout";
import CustomSelect from "./CustomSelect";

beforeEach(() => { viewState.clear(); localStorage.clear(); });
afterEach(() => { cleanup(); vi.unstubAllGlobals(); viewState.clear(); localStorage.clear(); });
function Page({ kind = "session", forceDrawer = false }: { kind?: string; forceDrawer?: boolean }) {
  return <DetailPanelProvider kind={kind} forceDrawer={forceDrawer}><PageHeader title="详情" navigation={<button>任务详情</button>} actions={<button>编辑</button>} />
    <DetailLayout panel={<><input aria-label="右栏草稿" /><CustomSelect ariaLabel="选择" value="one" onChange={() => {}}
      options={[{ value: "one", label: "一" }, { value: "two", label: "二" }]} /></>}>
      <input aria-label="正文草稿" />
    </DetailLayout>
  </DetailPanelProvider>;
}

it("closes from Escape, restores focus and preserves both panes' input", () => {
  render(<Page />);
  const side = screen.getByRole("textbox", { name: "右栏草稿" });
  fireEvent.change(side, { target: { value: "保留右栏草稿" } });
  fireEvent.change(screen.getByRole("textbox", { name: "正文草稿" }), { target: { value: "保留正文草稿" } });
  side.focus(); fireEvent.keyDown(side, { key: "Escape" });
  const toggle = screen.getByRole("button", { name: "展开详情栏" });
  expect(toggle.getAttribute("aria-expanded")).toBe("false");
  expect(document.getElementById(toggle.getAttribute("aria-controls")!)?.hidden).toBe(true);
  expect(document.activeElement).toBe(toggle);
  expect(screen.queryByRole("complementary", { name: "详情栏" })).toBeNull();
  expect((screen.getByRole("textbox", { name: "正文草稿" }) as HTMLInputElement).value).toBe("保留正文草稿");
  fireEvent.click(toggle);
  expect(toggle.getAttribute("aria-expanded")).toBe("true");
  expect(document.getElementById(toggle.getAttribute("aria-controls")!)?.hidden).toBe(false);
  expect((screen.getByRole("textbox", { name: "右栏草稿" }) as HTMLInputElement).value).toBe("保留右栏草稿");
});

it.each([["session", "terminal", "task"]])(
  "shares panel width and visibility between %s and %s while keeping %s independent",
  (detail, subpage, other) => {
    const page = render(<Page kind={detail} />);
    fireEvent.keyDown(screen.getByRole("separator", { name: "详情栏宽度" }), { key: "End" });
    fireEvent.click(screen.getByRole("button", { name: "收起详情栏" }));
    page.rerender(<Page kind={subpage} />);
    fireEvent.click(screen.getByRole("button", { name: "展开详情栏" }));
    expect(screen.getByRole("separator", { name: "详情栏宽度" }).getAttribute("aria-valuenow")).toBe(detail === "session" ? "1000" : "480");
    fireEvent.keyDown(screen.getByRole("separator", { name: "详情栏宽度" }), { key: "Home" });
    page.unmount(); viewState.clear();

    // 清空内存后从持久化偏好恢复，另一子页的修改也会反向同步。
    const restored = render(<Page kind={detail} />);
    expect(screen.getByRole("complementary", { name: "详情栏" })).toBeTruthy();
    expect(screen.getByRole("separator", { name: "详情栏宽度" }).getAttribute("aria-valuenow")).toBe("280");
    restored.rerender(<Page kind={other} />);
    expect(screen.getByRole("separator", { name: "详情栏宽度" }).getAttribute("aria-valuenow")).toBe("360");
    restored.unmount(); viewState.clear();
    render(<Page kind={subpage} />);
    expect(screen.getByRole("separator", { name: "详情栏宽度" }).getAttribute("aria-valuenow")).toBe("280");
  },
);

it("lets a selector consume Escape without hiding the detail panel", () => {
  render(<Page />);
  fireEvent.click(screen.getByRole("button", { name: "选择：一" }));
  fireEvent.keyDown(screen.getByRole("option", { name: "一" }), { key: "Escape" });
  expect(screen.queryByRole("listbox")).toBeNull();
  expect(screen.getByRole("complementary", { name: "详情栏" })).toBeTruthy();
  expect(screen.getByRole("button", { name: "选择：一" })).toBe(document.activeElement);
});

it("resizes within bounds, remembers each page type's width and restores the default on double click", () => {
  const first = render(<Page />);
  const resizer = screen.getByRole("separator", { name: "详情栏宽度" });
  expect(resizer.getAttribute("aria-valuenow")).toBe("360");
  fireEvent.keyDown(resizer, { key: "ArrowLeft" });
  expect(resizer.getAttribute("aria-valuenow")).toBe("368");
  fireEvent.keyDown(resizer, { key: "ArrowRight" });
  expect(resizer.getAttribute("aria-valuenow")).toBe("360");
  fireEvent.keyDown(resizer, { key: "Home" });
  fireEvent.keyDown(resizer, { key: "ArrowRight" });
  expect(resizer.getAttribute("aria-valuenow")).toBe("280");
  fireEvent.keyDown(resizer, { key: "End" });
  fireEvent.keyDown(resizer, { key: "ArrowLeft" });
  expect(resizer.getAttribute("aria-valuenow")).toBe("1000");
  fireEvent.click(screen.getByRole("button", { name: "收起详情栏" }));
  expect(screen.queryByRole("separator", { name: "详情栏宽度" })).toBeNull();
  first.unmount(); viewState.clear();
  const restored = render(<Page />);
  fireEvent.click(screen.getByRole("button", { name: "展开详情栏" }));
  expect(screen.getByRole("separator", { name: "详情栏宽度" }).getAttribute("aria-valuenow")).toBe("1000");
  restored.unmount(); viewState.clear();
  const project = render(<Page kind="project" />);
  expect(screen.getByRole("separator", { name: "详情栏宽度" }).getAttribute("aria-valuenow")).toBe("360");
  project.unmount();
  render(<Page />);
  fireEvent.doubleClick(screen.getByRole("separator", { name: "详情栏宽度" }));
  expect(screen.getByRole("separator", { name: "详情栏宽度" }).getAttribute("aria-valuenow")).toBe("360");
});

it("opens terminal file links in the regular panel and keeps the original terminal and mailbox inputs", () => {
  const project = { project: { id: "project" } as import("../types").Project, workspace_paths: [] };
  const fileContext = { project, scopeKey: "session:one" };
  const request = { sequence: 1, text: "src/app.ts:12" };
  function TerminalPage({ jump = false }) {
    return <DetailPanelProvider kind="terminal" fileContext={fileContext} fileRequest={jump ? request : null}>
      <PageHeader title="终端" />
      <DetailLayout panel={<textarea aria-label="信箱草稿" />}>
        <div className="xterm"><textarea aria-label="终端输入" /></div>
      </DetailLayout>
    </DetailPanelProvider>;
  }
  const page = render(<TerminalPage />);
  const mailbox = screen.getByRole("textbox", { name: "信箱草稿" });
  const terminal = screen.getByRole("textbox", { name: "终端输入" });
  fireEvent.change(mailbox, { target: { value: "待发送的消息" } });
  fireEvent.click(screen.getByRole("button", { name: "收起详情栏" }));
  terminal.focus();
  page.rerender(<TerminalPage jump />);
  const close = screen.getByRole("button", { name: "文件" });
  expect(screen.queryByRole("button", { name: "固定" })).toBeNull();
  expect(screen.getByRole("button", { name: "收起详情栏" })).toBeTruthy();
  expect(close.closest(".detail-panel-heading")).toBeTruthy();
  fireEvent.keyDown(close, { key: "Escape" });
  expect(document.activeElement).toBe(terminal);
  expect(screen.getByRole("button", { name: "协作" }).getAttribute("aria-pressed")).toBe("true");
  expect(screen.getByRole("textbox", { name: "信箱草稿" })).toBe(mailbox);
  expect(mailbox).toHaveProperty("value", "待发送的消息");
  expect(screen.getByRole("textbox", { name: "终端输入" })).toBe(terminal);
});

it("uses the same clamped width for the hosted header, resizer and body and preserves the user's wider preference", () => {
  let resize!: (width: number) => void;
  vi.stubGlobal("ResizeObserver", class {
    constructor(private measure: () => void) {}
    observe(node: HTMLElement) {
      if (!node.classList.contains("detail-workspace")) return;
      resize = width => {
        Object.defineProperty(node, "clientWidth", { configurable: true, value: width });
        act(() => this.measure());
      };
    }
    disconnect() {}
  });
  const project = { project: { id: "p" } as import("../types").Project, workspace_paths: [] };
  const { container } = render(<PageHeaderHost>
    <DetailPanelProvider kind="terminal" fileContext={{ project, scopeKey: "session:1" }}>
      <PageHeader title="长标题测试" />
      <DetailLayout panel={<textarea aria-label="协作草稿" />}>终端</DetailLayout>
    </DetailPanelProvider>
  </PageHeaderHost>);
  const draft = screen.getByRole("textbox", { name: "协作草稿" });
  const side = screen.getByRole("complementary");
  const assertWidth = (width: number) => {
    const title = container.querySelector<HTMLElement>(".detail-panel-heading")!;
    expect(title.style.getPropertyValue("--detail-panel-width")).toBe(width + "px");
    expect(side.style.getPropertyValue("--detail-panel-width")).toBe(width + "px");
    expect(screen.getByRole("separator").getAttribute("aria-valuenow")).toBe(String(width));
  };
  resize(1600);
  fireEvent.keyDown(screen.getByRole("separator"), { key: "End" });
  assertWidth(1000);
  resize(1050);
  assertWidth(662);
  fireEvent.click(screen.getByRole("button", { name: "文件" }));
  assertWidth(662);
  fireEvent.click(screen.getByRole("button", { name: "协作" }));
  expect(screen.getByRole("textbox", { name: "协作草稿" })).toBe(draft);
  assertWidth(662);
  resize(640);
  expect(screen.queryByRole("separator")).toBeNull();
  expect(side.contains(screen.getByRole("button", { name: "协作" }))).toBe(true);
  fireEvent.click(screen.getByRole("button", { name: "文件" }));
  fireEvent.pointerDown(screen.getByText("终端"));
  expect(side.hidden).toBe(true);
  fireEvent.click(screen.getByRole("button", { name: "展开详情栏" }));
  expect(screen.getByRole("button", { name: "文件" }).getAttribute("aria-pressed")).toBe("true");
  fireEvent.click(screen.getByRole("button", { name: "协作" }));
  fireEvent.pointerDown(screen.getByText("终端"));
  resize(1600);
  assertWidth(1000);
  expect(side.contains(screen.getByRole("button", { name: "协作" }))).toBe(false);
  expect(screen.getByRole("textbox", { name: "协作草稿" })).toBe(draft);
});

it("dismisses only a floating drawer on outside interaction, preserving inputs, portal menus and the docked preference", () => {
  const page = render(<Page forceDrawer />);
  const toggle = screen.getByRole("button", { name: "展开详情栏" });
  fireEvent.click(toggle);
  const side = screen.getByLabelText("右栏草稿");
  fireEvent.pointerDown(side);
  fireEvent.change(side, { target: { value: "草稿" } });
  fireEvent.click(screen.getByRole("button", { name: "选择：一" }));
  const option = screen.getByRole("option", { name: "二" });
  fireEvent.pointerDown(option);
  fireEvent.click(option);
  expect(screen.getByRole("complementary")).toBeTruthy();
  fireEvent.pointerDown(toggle);
  fireEvent.click(toggle);
  expect(screen.queryByRole("complementary")).toBeNull();
  fireEvent.click(toggle);
  const main = screen.getByLabelText("正文草稿");
  fireEvent.pointerDown(main);
  main.focus();
  expect(document.activeElement).toBe(main);
  expect(screen.queryByRole("complementary")).toBeNull();
  fireEvent.click(toggle);
  expect(screen.getByLabelText("右栏草稿")).toHaveProperty("value", "草稿");
  fireEvent.pointerDown(document.body);
  page.rerender(<Page />);
  fireEvent.pointerDown(main);
  expect(screen.getByRole("complementary")).toBeTruthy();
});
