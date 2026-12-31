import { citePanelSelection, setPanelContext } from "../workbench/references";
import type { ComponentProps } from "react";
import { LinkedComposer } from "../workspaces/LinkedMailbox";
import { open } from "@tauri-apps/plugin-dialog";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { api } from "../../api";
import { clearReadResources } from "../../hooks/readResource";
import { viewState } from "../../hooks/useViewState";
import type { AgentTool } from "../../types";
import { ChatDraftProvider, insertMessage, useChatDraft } from "./ChatDraft";
import { clearMessageDraft } from "./messageDraft";
import { TerminalMessageComposer } from "./TerminalMailbox";

const { listen, stop } = vi.hoisted(() => ({ listen: vi.fn(), stop: vi.fn() }));
vi.mock("@tauri-apps/api/webview", () => ({ getCurrentWebview: () => ({ onDragDropEvent: listen }) }));
vi.mock("@tauri-apps/plugin-dialog", () => ({ open: vi.fn() }));
vi.mock("../../api", () => ({ api: {
  getPackageDetail: vi.fn(), listSkills: vi.fn(), listScheduleTemplates: vi.fn(),
  getWorkspaceSettings: vi.fn(), chatCacheImage: vi.fn(), historySendMessage: vi.fn(),
} }));

function Quote({ text = "第一行\r\n第二行" }: { text?: string }) {
  const draft = useChatDraft();
  return <button onClick={() => insertMessage(draft!, text, true)}>添加引用</button>;
}
function composer(id = "a", agent: AgentTool = "codex", quote?: string) {
  return <ChatDraftProvider enabled>
    <Quote text={quote} />
    <TerminalMessageComposer sessionId={id} terminalId="" live={false} history
      notification={null} refresh={async () => {}}
      commands={{ agent, id, project_id: "project", workspace_path_id: "workspace" }}
      cacheImage={image => api.chatCacheImage(id, image)}
      sendStopped={async text => { await api.historySendMessage(id, text); }} />
  </ChatDraftProvider>;
}
const editor = () => screen.getByRole("textbox", { name: "发送消息" }) as HTMLTextAreaElement;
const button = (name: string) => screen.getByRole("button", { name });
const change = (value: string) => fireEvent.change(editor(), { target: { value } });
function restart(id = "a") {
  cleanup();
  viewState.clear();
  clearReadResources();
  render(composer(id));
}

beforeEach(() => {
  vi.resetAllMocks();
  listen.mockResolvedValue(stop);
  localStorage.clear();
  viewState.clear();
  clearReadResources();
  vi.mocked(api.getPackageDetail).mockResolvedValue(null);
  vi.mocked(api.listScheduleTemplates).mockResolvedValue([]);
  vi.mocked(api.listSkills).mockResolvedValue({ locations: [], resources: [], warnings: [] });
});
afterEach(() => { cleanup(); vi.unstubAllGlobals(); vi.restoreAllMocks(); });

it("按工作区和会话恢复引用、正文与目录，按完整正文限长，接续失败后保留，确认发送后清空", async () => {
  vi.stubGlobal("__TAURI_INTERNALS__", {});
  let home = "甲";
  vi.mocked(api.getWorkspaceSettings).mockImplementation(async () => ({
    db_path: "/" + home + "/db", noending_home: "/" + home, home_source: "explicit_env",
  }));
  const ready = () => waitFor(() => expect(editor().readOnly).toBe(false));
  render(composer());
  await ready();
  change("继续核对");
  fireEvent.click(button("添加引用"));
  vi.mocked(open).mockResolvedValue(["C:\\Project Files\\docs"]);
  fireEvent.click(button("添加附件"));
  fireEvent.click(screen.getByRole("menuitem", { name: "添加文件夹" }));
  const path = await screen.findByRole("button", { name: "查看路径 docs" });
  expect(open).toHaveBeenCalledWith(expect.objectContaining({ directory: true, multiple: true }));
  fireEvent.click(path);
  expect(within(screen.getByRole("dialog", { name: "附件路径" })).getByText("C:\\Project Files\\docs")).toBeTruthy();
  fireEvent.click(button("关闭弹窗"));
  restart("b");
  await ready();
  expect(editor().value).toBe("");
  expect(screen.queryByRole("group", { name: "随消息发送的内容" })).toBeNull();
  home = "乙";
  restart();
  await ready();
  expect(editor().value).toBe("");
  home = "甲";
  restart();
  await ready();
  expect(editor().value).toBe("继续核对");
  expect(button("查看引用 1")).toBeTruthy();
  expect(button("查看路径 docs")).toBeTruthy();
  change("字".repeat(5461));
  expect(button("发送")).toHaveProperty("disabled", true);
  expect(screen.getByRole("alert").textContent).toContain("16 KiB");
  change("继续核对");
  vi.mocked(api.historySendMessage).mockRejectedValueOnce("暂未连接").mockResolvedValueOnce("new");
  fireEvent.click(button("发送"));
  await screen.findByText("暂未连接");
  expect(editor().value).toBe("继续核对");
  expect(button("查看引用 1")).toBeTruthy();
  fireEvent.click(button("发送"));
  await waitFor(() => expect(editor().value).toBe(""));
  expect(api.historySendMessage).toHaveBeenLastCalledWith("a", "> 第一行\n> 第二行\n\n继续核对\n\nC:\\Project Files\\docs");
  restart();
  await ready();
  expect(editor().value).toBe("");
  expect(screen.queryByRole("group", { name: "随消息发送的内容" })).toBeNull();
});

it("引用标签显示可读文字，展开和发送仍保留完整链接与格式", async () => {
  const original = "核对 [文件.ts:18](src/path(1)/文件.ts:18) 的 **修复** 和 `restore()`";
  render(composer("a", "codex", original));
  fireEvent.click(button("添加引用"));
  expect(button("查看引用 1").textContent).toBe("核对 文件.ts:18 的 修复 和 restore()");
  fireEvent.click(button("查看引用 1"));
  expect(screen.getByRole("dialog", { name: "引用内容" }).textContent).toContain(original);
  fireEvent.click(button("关闭弹窗"));
  change("继续");
  fireEvent.click(button("发送"));
  await waitFor(() => expect(api.historySendMessage).toHaveBeenCalledWith("a", "> " + original + "\n\n继续"));
});

it("粘贴图片保留选中的草稿文字，只用当次图片预览，关闭和移除时释放临时链接", async () => {
  const create = vi.fn(() => "blob:fixture");
  const revoke = vi.fn();
  vi.stubGlobal("URL", class extends URL {
    static createObjectURL = create;
    static revokeObjectURL = revoke;
  });
  render(composer());
  change("不要替换这几个字");
  editor().select();
  vi.mocked(api.chatCacheImage).mockResolvedValue("/cache/owned.png");
  const file = new File(["test"], "截图.png", { type: "image/png" });
  fireEvent.paste(editor(), { clipboardData: { files: [file] } });
  const preview = await screen.findByRole("button", { name: "预览图片 截图.png" });
  expect(editor().value).toBe("不要替换这几个字");
  expect(create).toHaveBeenCalledWith(file);
  preview.focus();
  fireEvent.click(preview);
  const dialog = screen.getByRole("dialog", { name: "图片预览" });
  expect(within(dialog).getByRole("img").getAttribute("src")).toBe("blob:fixture");
  fireEvent.keyDown(dialog, { key: "Escape" });
  expect(document.activeElement).toBe(preview);
  fireEvent.click(button("移除附件 截图.png"));
  expect(revoke).toHaveBeenCalledTimes(2);
  expect(screen.queryByRole("group", { name: "随消息发送的内容" })).toBeNull();
  fireEvent.drop(editor(), { dataTransfer: { files: [file], types: ["Files"] } });
  await screen.findByRole("button", { name: "预览图片 截图.png" });
  create.mockClear();
  restart();
  expect(button("查看路径 截图.png").title).toBe("/cache/owned.png");
  expect(create).not.toHaveBeenCalled();
  expect(api.historySendMessage).not.toHaveBeenCalled();
});

it("文件选择器的迟到结果不进入另一会话，失效草稿不因粘贴完成而复活", async () => {
  let select!: (files: string[]) => void;
  vi.mocked(open).mockImplementationOnce(() => new Promise(resolve => { select = resolve; }));
  const ui = render(composer());
  fireEvent.click(button("添加附件"));
  fireEvent.click(screen.getByRole("menuitem", { name: "添加文件" }));
  ui.rerender(composer("b"));
  change("另一条草稿");
  await act(async () => select(["/private/example.md"]));
  expect(editor().value).toBe("另一条草稿");
  expect(screen.queryByRole("group", { name: "随消息发送的内容" })).toBeNull();
  let complete!: (path: string) => void;
  vi.mocked(api.chatCacheImage).mockImplementationOnce(() => new Promise(resolve => { complete = resolve; }));
  fireEvent.paste(editor(), { clipboardData: { files: [new File(["x"], "图.png", { type: "image/png" })] } });
  await waitFor(() => expect(api.chatCacheImage).toHaveBeenCalled());
  ui.unmount();
  clearMessageDraft("b");
  await act(async () => complete("/private/cached.png"));
  restart("b");
  expect(editor().value).toBe("");
  expect(screen.queryByRole("group", { name: "随消息发送的内容" })).toBeNull();
});

it("原生拖放按缩放后的实际落点接收本机路径，忽略覆盖层和已离开的会话", async () => {
  vi.stubGlobal("__TAURI_INTERNALS__", {});
  vi.stubGlobal("devicePixelRatio", 2);
  vi.mocked(api.getWorkspaceSettings).mockResolvedValue({ db_path: "/db", noending_home: "/", home_source: "explicit_env" });
  const panes = (id: string) => <>
    <section className="detail-main-conversation" aria-label="左侧">{composer(id)}</section>
    <section className="detail-main-conversation" aria-label="右侧">{composer("other")}</section>
  </>;
  const ui = render(panes("a"));
  const left = within(screen.getByRole("region", { name: "左侧" }));
  const right = within(screen.getByRole("region", { name: "右侧" }));
  await waitFor(() => expect(listen).toHaveBeenCalledTimes(2));
  const target = vi.fn().mockReturnValue(document.body);
  Object.defineProperty(document, "elementFromPoint", { configurable: true, value: target });
  try {
    const listeners = listen.mock.calls.map(call => call[0]);
    const drop = (paths: string[]) => act(() => listeners.forEach(emit => emit({ payload: { type: "drop", paths, position: {
      toLogical: (ratio: number) => ({ x: 60 / ratio, y: 90 / ratio }),
    } } })));
    drop(["/tmp/ignored.txt"]);
    expect(target).toHaveBeenCalledWith(30, 45);
    target.mockReturnValue(left.getByRole("textbox"));
    drop(["/tmp/demo.ts", "/tmp/demo.ts", "C:\\docs\\file.txt"]);
    expect(button("查看路径 demo.ts").title).toBe("/tmp/demo.ts");
    expect(button("查看路径 file.txt").title).toBe("C:\\docs\\file.txt");
    expect(screen.queryByRole("button", { name: "查看路径 ignored.txt" })).toBeNull();
    expect(right.queryByRole("group", { name: "随消息发送的内容" })).toBeNull();
    fireEvent.click(right.getByRole("button", { name: "添加引用" }));
    expect(left.queryByRole("button", { name: "查看引用 1" })).toBeNull();
    expect(right.getByRole("button", { name: "查看引用 1" })).toBeTruthy();
    ui.rerender(panes("b"));
    await waitFor(() => expect(stop).toHaveBeenCalled());
    target.mockReturnValue(left.getByRole("textbox"));
    drop(["/tmp/late.ts"]);
    expect(left.queryByRole("group", { name: "随消息发送的内容" })).toBeNull();
  } finally { Reflect.deleteProperty(document, "elementFromPoint"); }
});

it.each([
  ["codex", "$noending:ne-recall "], ["pi", "/skill:ne-recall "],
  ["claude_code", "/ne-recall "], ["antigravity", "/ne-recall "],
] as const)("%s 发现已开启的官方技能并只插入对应语法，第二次回车才会投递", async (agent, value) => {
  vi.mocked(api.getPackageDetail).mockResolvedValue({
    entry: { agent, id: "noending.official/" + agent, origin: "noending_managed", scopes: [{ state: "enabled" }] },
    contents: { skills: ["ne-recall"] },
  } as import("../../types").PackageDetail);
  render(composer("a", agent));
  expect(api.getPackageDetail).not.toHaveBeenCalled();
  expect(api.listSkills).not.toHaveBeenCalled();
  change("/ne");
  fireEvent.keyDown(editor(), { key: "Enter" });
  const choice = await screen.findByRole("option", { name: /ne-recall/ });
  expect(api.getPackageDetail).toHaveBeenCalledWith("noending.official/" + agent);
  expect(choice.textContent).toContain(value.trim());
  expect(editor().value).toBe("/ne");
  fireEvent.keyDown(editor(), { key: "Enter", isComposing: true });
  fireEvent.keyDown(editor(), { key: "Enter", keyCode: 229 });
  expect(editor().value).toBe("/ne");
  fireEvent.keyDown(editor(), { key: "Enter" });
  expect(editor().value).toBe(value);
  expect(document.activeElement).toBe(editor());
  expect(screen.queryByRole("listbox")).toBeNull();
  expect(api.historySendMessage).not.toHaveBeenCalled();
  fireEvent.keyDown(editor(), { key: "Enter" });
  await waitFor(() => expect(editor().value).toBe(""));
  expect(api.historySendMessage).toHaveBeenCalledWith("a", value);
});

it("只列出当前目录内适配的技能，模板可用键盘选择且不会触发定时指令", async () => {
  const skill = (name: string, location: string) => ({
    name, id: name, description: "说明", path: "/skills/" + name, locations: [location], entry_paths: [], entry_links: [],
    registered: false, revision: "1", error: null,
  });
  vi.mocked(api.listSkills).mockResolvedValue({
    locations: [
      { id: "shared", agent: null, path: "/.agents/skills", label: "共享", scope: "project" },
      { id: "claude", agent: "claude_code", path: "/.claude/skills", label: "Claude", scope: "user" },
    ],
    resources: [skill("test", "shared"), skill("hidden", "claude"), skill("line\nbreak", "shared")], warnings: [],
  });
  vi.mocked(api.getPackageDetail).mockResolvedValue({
    entry: { agent: "codex", id: "noending.official/codex", origin: "noending_managed", scopes: [{ state: "disabled" }] },
    contents: { skills: ["ne-idea"] },
  } as import("../../types").PackageDetail);
  vi.mocked(api.listScheduleTemplates).mockResolvedValue([{ id: "t", definition: {
    name: "验收", description: "先验证功能，再写报告。", frequency: { kind: "interval", minutes: 30 },
  } }]);
  render(composer());
  change("草稿先保留 /");
  await screen.findByRole("option", { name: /验收/ });
  expect(api.listSkills).toHaveBeenCalledWith({ project_id: "project", workspace_path_id: "workspace" });
  expect(screen.getAllByRole("option")).toHaveLength(2);
  expect(screen.getByRole("option", { selected: true }).textContent).toContain("$test");
  fireEvent.keyDown(editor(), { key: "ArrowDown" });
  expect(screen.getByRole("option", { selected: true }).textContent).toContain("验收");
  fireEvent.keyDown(editor(), { key: "Tab" });
  expect(editor().value).toBe("草稿先保留 先验证功能，再写报告。");
  change("不要误发 /unknown");
  await screen.findByText("没有匹配的技能或指令模板");
  fireEvent.keyDown(editor(), { key: "Enter" });
  expect(api.historySendMessage).not.toHaveBeenCalled();
  fireEvent.keyDown(editor(), { key: "Escape" });
  expect(screen.queryByRole("listbox")).toBeNull();
  expect(editor().value).toBe("不要误发 /unknown");
});

it("展开长输入保持选区，Escape 先关闭指令菜单再收起编辑区，输入法确认不发送", async () => {
  render(composer());
  const long = "输入一段长文字。".repeat(60);
  change(long);
  editor().setSelectionRange(3, 12);
  fireEvent.click(button("展开输入框"));
  expect(document.activeElement).toBe(editor());
  expect([editor().selectionStart, editor().selectionEnd]).toEqual([3, 12]);
  change(long + "\n/");
  await screen.findByText("当前没有可用的技能或指令模板");
  fireEvent.keyDown(editor(), { key: "Escape" });
  expect(button("收起输入框")).toBeTruthy();
  fireEvent.keyDown(editor(), { key: "Escape", isComposing: true });
  expect(button("收起输入框")).toBeTruthy();
  fireEvent.keyDown(editor(), { key: "Escape" });
  expect(button("展开输入框")).toBeTruthy();
  expect(editor().value).toBe(long + "\n/");
  expect(api.historySendMessage).not.toHaveBeenCalled();
});

it("从单会话切换到分屏再返回，草稿与当次粘贴的预览仍归原会话", async () => {
  vi.mocked(api.chatCacheImage).mockResolvedValue("/cache/owned.png");
  const ui = render(composer());
  change("原会话");
  fireEvent.click(button("添加引用"));
  fireEvent.paste(editor(), { clipboardData: { files: [new File(["x"], "草图.png", { type: "image/png" })] } });
  await screen.findByRole("button", { name: "预览图片 草图.png" });
  ui.rerender(<>
    <section aria-label="左侧">{composer("b")}</section>
    <section aria-label="右侧">{composer()}</section>
  </>);
  const left = within(screen.getByRole("region", { name: "左侧" }));
  const right = within(screen.getByRole("region", { name: "右侧" }));
  expect(left.getByRole("textbox")).toHaveProperty("value", "");
  expect(left.queryByRole("group", { name: "随消息发送的内容" })).toBeNull();
  expect(right.getByRole("textbox")).toHaveProperty("value", "原会话");
  expect(right.getByRole("button", { name: "预览图片 草图.png" })).toBeTruthy();
  fireEvent.change(left.getByRole("textbox"), { target: { value: "另一个会话" } });
  ui.rerender(composer());
  expect(editor().value).toBe("原会话");
  expect(button("查看引用 1")).toBeTruthy();
  expect(button("预览图片 草图.png")).toBeTruthy();
  expect(api.historySendMessage).not.toHaveBeenCalled();
});

it("拒绝不支持的图片格式，不会覆盖正文或把文件内容当作路径", async () => {
  render(composer());
  change("原草稿");
  fireEvent.paste(editor(), { clipboardData: { files: [
    new File(["<svg/>"], "图片.svg", { type: "image/svg+xml" }),
  ] } });
  expect((await screen.findByRole("alert")).textContent).toContain("PNG、JPEG 和 WebP");
  expect(api.chatCacheImage).not.toHaveBeenCalled();
  expect(editor().value).toBe("原草稿");
  expect(screen.queryByRole("group", { name: "随消息发送的内容" })).toBeNull();
});

it("随当前面板更新引用，可固定和检查，接续失败后重试仍指向原画板", async () => {
  const page = { id: "tab-a", kind: "mcp", appId: "diagram", title: "设计图", target: "board-1",
    url: "https://example.org/private-path?token=hidden#secret" };
  setPanelContext("a", page);
  render(composer());
  expect(button("发送")).toHaveProperty("disabled", true);
  act(() => setPanelContext("a", null));
  expect(screen.queryByRole("button", { name: /查看工作台引用/ })).toBeNull();
  act(() => setPanelContext("a", page));
  fireEvent.click(button("固定工作台引用"));
  act(() => setPanelContext("a", { ...page, target: "board-2" }));
  fireEvent.click(button("查看工作台引用 设计图"));
  const preview = screen.getByRole("dialog", { name: "引用内容" });
  expect(preview.textContent).toContain("board-1");
  expect(preview.textContent).not.toMatch(/board-2|private-path|hidden|secret/);
  fireEvent.click(button("关闭弹窗"));
  change("/review 这张图");
  expect(JSON.stringify(localStorage)).not.toMatch(/board-1|private-path|hidden|secret/);
  vi.mocked(api.historySendMessage).mockRejectedValueOnce("接续失败").mockResolvedValueOnce("t");
  fireEvent.click(button("发送"));
  await screen.findByText("接续失败");
  fireEvent.click(button("发送"));
  await waitFor(() => expect(editor().value).toBe(""));
  const body = "/review 这张图\n\n> 工作台引用 · 设计图\n> 类型 mcp\n> 面板 tab-a\n> 应用 diagram\n> 目标 board-1\n> 来源 https://example.org";
  expect(vi.mocked(api.historySendMessage).mock.calls).toEqual([["a", body], ["a", body]]);
  fireEvent.click(button("查看工作台引用 设计图"));
  expect(screen.getByRole("dialog").textContent).toContain("board-2");
});

it("移除只影响当前草稿，两个并排输入框不互带面板或选区，成功回执保留新选区", async () => {
  setPanelContext("a", { id:"one", title:"甲", kind:"terminal" });
  setPanelContext("b", { id:"two", title:"乙", kind:"web" });
  render(<><section aria-label="左">{composer("a")}</section><section aria-label="右">{composer("b")}</section></>);
  const left = within(screen.getByRole("region", { name:"左" }));
  const right = within(screen.getByRole("region", { name:"右" }));
  fireEvent.click(left.getByRole("button", { name:"移除工作台引用 甲" }));
  act(() => setPanelContext("a", { id:"one", title:"甲", kind:"terminal" }));
  expect(left.queryByRole("group", {name:"随消息发送的内容"})).toBeNull();
  fireEvent.change(left.getByRole("textbox"), {target:{value:"仅正文"}});
  fireEvent.click(left.getByRole("button", {name:"发送"}));
  await left.findByRole("button", {name:"查看工作台引用 甲"});
  expect(api.historySendMessage).toHaveBeenCalledWith("a", "仅正文");
  act(() => {
    citePanelSelection("b", "第一行\n第二行 https://site.test/path?token=test");
    setPanelContext("b", null);
  });
  right.getByRole("button", {name:"查看工作台引用 选区 · 乙"});
  expect(left.queryByRole("button", {name:/选区/})).toBeNull();
  let finish!: (value:string) => void;
  vi.mocked(api.historySendMessage).mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }));
  fireEvent.click(right.getByRole("button", {name:"发送"}));
  act(() => citePanelSelection("b", "文件中选取的新文字"));
  await act(async () => { finish("done"); });
  expect(api.historySendMessage).toHaveBeenLastCalledWith("b",
    "> 工作台引用 · 乙\n> 类型 web\n> 面板 two\n> 选区引用\n> 第一行\n> 第二行 https://site.test");
  expect(right.queryByRole("button", {name:"查看工作台引用 选区 · 乙"})).toBeNull();
  right.getByRole("button", {name:"查看工作台引用 选区 · 文件中选取的新文字"});
  fireEvent.click(right.getByRole("button", {name:"移除工作台引用 选区 · 文件中选取的新文字"}));
  expect(right.getByRole("button", {name:"发送"})).toHaveProperty("disabled",true);
});

it("面板内容计入消息限长，敏感标题与地址不进入待发正文", async () => {
  setPanelContext("a", { id:"tab", kind:"web", title:"https://site.test/?key=secret",
    url:"https://admin:password@site.test/path", target:"https://site.test/private?token=internal" });
  render(composer());
  change("x".repeat(16380));
  expect(button("发送")).toHaveProperty("disabled",true);
  expect(screen.getByRole("alert").textContent).toContain("16 KiB");
  change("继续");
  fireEvent.click(button("发送"));
  await waitFor(() => expect(editor().value).toBe(""));
  expect(api.historySendMessage).toHaveBeenCalledWith("a", "> 工作台引用 · 工作台\n> 类型 web\n> 面板 tab\n\n继续");
});

it("同名互联会话既不显示也不发送本地面板引用", () => {
  setPanelContext("same", { id:"private", title:"本地", kind:"terminal" });
  citePanelSelection("same", "本地选区");
  type Props = ComponentProps<typeof LinkedComposer>;
  const start = vi.fn(() => true);
  const source = {memory:{ drafts:new Map(), sent:new Map() }} as Props["source"];
  render(<LinkedComposer id="same" source={source} disabled={false}
    intents={{ start } as unknown as Props["intents"]} />);
  expect(screen.queryByRole("group", {name:"随消息发送的内容"})).toBeNull();
  fireEvent.change(screen.getByRole("textbox"), {target:{value:"远端正文"}});
  fireEvent.click(button("发送"));
  expect(start).toHaveBeenCalledWith("same","message","远端正文","queue",true);
});

it("隐藏面板会解除自动引用，清理草稿不会留下已固定的选区", async () => {
  setPanelContext("a", { id:"tab", kind:"web", title:"文档", url:"https://example.org/path" });
  render(composer());
  change("核对文档");
  fireEvent.click(button("查看工作台引用 文档"));
  screen.getByRole("dialog", { name:"引用内容" });
  act(() => setPanelContext("a", null));
  expect(screen.queryByRole("dialog")).toBeNull();
  fireEvent.click(button("发送"));
  await waitFor(() => expect(editor().value).toBe(""));
  expect(api.historySendMessage).toHaveBeenCalledWith("a","核对文档");
  act(() => citePanelSelection("a","文件选区"));
  button("查看工作台引用 选区 · 文件选区");
  expect(screen.queryByRole("dialog")).toBeNull();
  act(() => clearMessageDraft("a"));
  expect(screen.queryByRole("group", {name:"随消息发送的内容"})).toBeNull();
  expect(button("发送")).toHaveProperty("disabled",true);
});
