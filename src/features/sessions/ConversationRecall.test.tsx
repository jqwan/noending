import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { createRef, type ComponentProps } from "react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { api } from "../../api";
import CommandPalette from "../../components/CommandPalette";
import { viewState } from "../../hooks/useViewState";
import ConversationNav from "./ConversationNav";
import ConversationRecall from "./ConversationRecall";
import { ConversationSelection } from "./ConversationSelection";
import { MessageFileOpen } from "./MessageMarkdown";
import SessionMessage from "./SessionMessage";
import type { MessageAnchor } from "./messageNavigation";

vi.mock("../../api", () => ({ api: { lookupNavigation: vi.fn(async () => ({ items: [], has_more: false })),
  searchHistoryMessages: vi.fn() } }));
vi.mock("../../components/Toast", () => ({ showToast: vi.fn() }));
const writeText = vi.fn(async (_text: string) => {});
const navigate = vi.fn(), file = vi.fn();
beforeEach(() => vi.stubGlobal("navigator", { clipboard: { writeText } }));
afterEach(() => { cleanup(); viewState.clear(); localStorage.clear(); vi.clearAllMocks(); vi.unstubAllGlobals(); });

const button = (name: string) => screen.getByRole("button", { name });
function more(name: string) {
  fireEvent.click(button("更多消息操作"));
  return screen.getByRole("menuitem", { name });
}
const topic = "查一下部署边界";
const code = "const deploy = '部署';";
const result = "看 **部署** 清单\n\n`src/部署.ts`\n\n```ts\n" + code + "\n```";
type Props = Partial<ComponentProps<typeof ConversationRecall>>;
function reader(ordinal: number, props: Props = {}) {
  const id = "m" + ordinal;
  const user = ordinal === 3;
  return <ConversationSelection>
    <ConversationRecall key={props.anchor?.requestId} sessionId="same" generation={1} navigate={navigate} {...props}>
      <div className="conversation-scroll" tabIndex={0}>
        <MessageFileOpen.Provider value={file}>
          <SessionMessage ordinal={ordinal} highlighted={id === props.anchor?.id} msg={{ id, sequence: ordinal, ts: null,
            role: user ? "user" : "assistant", who: user ? "用户" : "Codex", content: user ? topic : result, turnFinal: true }} />
        </MessageFileOpen.Provider>
      </div>
    </ConversationRecall>
  </ConversationSelection>;
}

it("按查询结果跨页切换和摘录，Markdown 高亮不改原文、代码和项目文件定位", async () => {
  vi.mocked(api.searchHistoryMessages).mockResolvedValue({ has_more: true, items: [
    { session_id: "same", id: "m91", title: "本会话", timestamp: null, snippet: "看「部署」清单" },
    { session_id: "other", id: "m5", title: "其他会话", timestamp: null, snippet: "「部署」到测试环境" },
    { session_id: "same", id: "m3", title: "本会话", timestamp: null, snippet: "查一下「部署」边界" },
  ] });
  const palette = render(<CommandPalette navigate={navigate} onClose={vi.fn()} />);
  fireEvent.click(button("历史消息"));
  fireEvent.change(screen.getByRole("combobox"), { target: { value: "部署" } });
  fireEvent.click(await screen.findByRole("option", { name: /部署.*清单/ }));
  palette.unmount();
  const first: MessageAnchor = navigate.mock.calls[0][0].messageAnchor;
  const page = render(reader(91, { anchor: first }));
  const row = screen.getByRole("article");
  expect(row.querySelector("strong mark")?.textContent).toBe("部署");
  expect(row.querySelector("pre mark")?.textContent).toBe("部署");
  expect(row.querySelector('[data-syntax="keyword"]')?.textContent).toBe("const");
  expect(screen.getByRole("status").textContent).toBe("1 / 2+");
  fireEvent.click(button("src/部署.ts"));
  expect(file).toHaveBeenCalledWith("src/部署.ts");
  await act(async () => fireEvent.click(button("复制代码")));
  expect(writeText).toHaveBeenLastCalledWith(code);
  await act(async () => fireEvent.click(button("复制消息")));
  expect(writeText).toHaveBeenLastCalledWith(result);
  fireEvent.click(more("加入摘录"));
  expect(button("摘录第 91 条消息").getAttribute("aria-pressed")).toBe("true");
  fireEvent.keyDown(row, { key: "F3", keyCode: 229 });
  expect(navigate).toHaveBeenCalledTimes(1);
  fireEvent.click(button("下一个匹配"));
  const second: MessageAnchor = navigate.mock.calls[1][0].messageAnchor;
  expect(second.id).toBe("m3");
  page.rerender(reader(3, { anchor: second }));
  expect(screen.getByRole("article").querySelector("mark")?.textContent).toBe("部署");
  fireEvent.click(button("摘录第 3 条消息"));
  fireEvent.click(button("预览"));
  const text = "**用户**\n\n" + topic + "\n\n---\n\n**Codex**\n\n" + result;
  expect((screen.getByRole("textbox", { name: "Markdown 原文" }) as HTMLTextAreaElement).value).toBe(text);
  await act(async () => fireEvent.click(button("复制 Markdown")));
  expect(writeText).toHaveBeenLastCalledWith(text);
  fireEvent.keyDown(screen.getByRole("dialog"), { key: "Escape" });
  expect(screen.queryByRole("dialog")).toBeNull();
  fireEvent.keyDown(screen.getByRole("article"), { key: "g", metaKey: true, shiftKey: true });
  expect(navigate).toHaveBeenLastCalledWith(expect.objectContaining({ messageAnchor: expect.objectContaining({ id: "m91" }) }));
  fireEvent.keyDown(screen.getByRole("article"), { key: "Escape" });
  expect(screen.queryByRole("group", { name: "会话搜索结果" })).toBeNull();
  expect(screen.getByRole("article").querySelector("mark")).toBeNull();
  expect(document.activeElement).toBe(page.container.querySelector(".conversation-scroll"));
  expect(screen.getByText("已摘录 2 条")).toBeTruthy();
  fireEvent.click(button("清空"));
  expect(screen.queryByRole("group", { name: "对话摘录" })).toBeNull();
});

it("长消息中按字面匹配标点和带重音字符，关闭搜索保留阅读位置所需的全文", () => {
  const content = "前文。".repeat(180) + "Café + [x]. 最后的消息";
  const anchor = { id: "m7", requestId: 1, search: { query: "cafe + [x].", more: false, hits: [{ id: "m7" }] } };
  render(<ConversationRecall sessionId="same" generation={1} anchor={anchor} navigate={navigate}>
    <SessionMessage ordinal={7} highlighted msg={{ id: "m7", sequence: 7, content, ts: null, who: "用户", role: "user", turnFinal: true }} />
  </ConversationRecall>);
  const body = screen.getByRole("article").querySelector(".body")!;
  expect(body.querySelector("mark")?.textContent).toBe("Café + [x].");
  fireEvent.click(button("关闭搜索结果"));
  expect(body.querySelector("mark")).toBeNull();
  expect(body.textContent).toBe(content);
});

it("仅恢复同一会话的收藏定位，改写后清除摘录，也能在全局搜索打开复制的链接", async () => {
  const first = render(reader(3));
  fireEvent.click(button("收藏消息"));
  fireEvent.click(more("加入摘录"));
  const copy = more("复制消息链接");
  await act(async () => fireEvent.click(copy));
  const link = writeText.mock.calls[0][0];
  expect(link).toBe("noending://message/local/same/m3/3");
  expect(JSON.stringify(localStorage)).not.toContain(topic);
  first.rerender(reader(3, { generation: 2 }));
  expect(screen.queryByRole("group", { name: "对话摘录" })).toBeNull();
  first.unmount();
  viewState.clear();
  const next = render(reader(91, { sessionId: "other" }));
  expect(screen.queryByRole("button", { name: "收藏的消息" })).toBeNull();
  next.rerender(reader(91));
  fireEvent.click(button("收藏的消息"));
  fireEvent.click(screen.getByRole("menuitem", { name: /#3.*用户/ }));
  expect(navigate).toHaveBeenLastCalledWith(expect.objectContaining({
    view: "session", sessionId: "same", messageAnchor: expect.objectContaining({ id: "m3", ordinal: 3 }),
  }));
  fireEvent.click(button("收藏的消息"));
  fireEvent.click(screen.getByRole("menuitem", { name: "取消收藏第 3 条消息" }));
  expect(screen.queryByRole("button", { name: "收藏的消息" })).toBeNull();
  next.unmount();
  render(<CommandPalette onClose={vi.fn()} navigate={navigate} />);
  const input = screen.getByRole("combobox");
  fireEvent.change(input, { target: { value: link } });
  expect(screen.getByRole("option", { name: /打开第 3 条消息/ })).toBeTruthy();
  fireEvent.keyDown(input, { key: "Enter" });
  expect(navigate).toHaveBeenCalledTimes(2);
  expect(navigate).toHaveBeenLastCalledWith(expect.objectContaining({
    view: "session", sessionId: "same", messageAnchor: expect.objectContaining({ id: "m3" }),
  }));
});

it("互联收藏和摘录按授权隔离，复制链接不外带授权标识或设备地址", async () => {
  const remote = { origin: "https://desk.lab.ts.net", grant: "private-grant", online: true };
  const page = render(reader(3, { remote }));
  fireEvent.click(button("收藏消息"));
  fireEvent.click(more("加入摘录"));
  const copy = more("复制消息链接");
  await act(async () => fireEvent.click(copy));
  const link = writeText.mock.calls[0][0];
  expect(link).toMatch(/^noending:\/\/message\/[a-f0-9-]{36}\/same\/m3\/3$/);
  page.rerender(reader(3, { remote: { ...remote, online: false } }));
  expect(button("取消收藏消息")).toBeTruthy();
  page.rerender(reader(3, { remote: { ...remote, grant: "new" } }));
  expect(button("收藏消息")).toBeTruthy();
  expect(screen.queryByRole("group", { name: "对话摘录" })).toBeNull();
  page.rerender(reader(3));
  expect(button("收藏消息")).toBeTruthy();
  expect(screen.queryByRole("button", { name: "收藏的消息" })).toBeNull();
});

it("筛选提问可搜索摘要和编号，中文输入法确认时不提前跳转，关闭后焦点归还目录", () => {
  const jump = vi.fn();
  const scrollerRef = createRef<HTMLDivElement>();
  const marks = [{ ordinal: 4, preview: "草稿" }, { ordinal: 12, preview: "发布 Alpha" }, { ordinal: 55, preview: "发布结果" }];
  render(<><div ref={scrollerRef} /><ConversationNav scrollerRef={scrollerRef} marks={marks} ordinalBySeq={new Map()}
    busyMark={null} reachesTail onJump={jump} /></>);
  const trigger = button("提问目录");
  fireEvent.click(trigger);
  const menu = screen.getByRole("menu");
  const input = within(menu).getByRole("searchbox", { name: "筛选提问" });
  fireEvent.change(input, { target: { value: "发布 alpha" } });
  expect(within(menu).getByRole("menuitem").textContent).toContain("发布 Alpha");
  fireEvent.keyDown(input, { key: "Enter", keyCode: 229 });
  expect(jump).not.toHaveBeenCalled();
  fireEvent.change(input, { target: { value: "无匹配" } });
  expect(screen.getByText("没有匹配的提问")).toBeTruthy();
  fireEvent.change(input, { target: { value: "#4" } });
  fireEvent.keyDown(input, { key: "Enter" });
  expect(jump).toHaveBeenCalledWith(4);
  expect(document.activeElement).toBe(trigger);
  fireEvent.click(trigger);
  expect(screen.getAllByRole("menuitem")).toHaveLength(3);
});

it("会话内搜索可翻过第 20 条，末页单条也能退回上一批，继续按原文定位", async () => {
  const hit = (n: number) => ({ session_id: "same", id: "m" + n, ordinal: n, title: "本会话",
    timestamp: null, snippet: "确认部署 " + n });
  vi.mocked(api.searchHistoryMessages).mockImplementation(async (_, id, before) => {
    expect(id).toBe("same");
    return before === 2 ? { items: [hit(1)], has_more: false } :
      { items: Array.from({ length: 20 }, (_, i) => hit(21 - i)), has_more: true };
  });
  const search = render(<CommandPalette navigate={navigate} onClose={() => {}} session={{ id: "same", openMail: vi.fn() }} />);
  const input = screen.getByRole("combobox");
  fireEvent.change(input, { target: { value: "部署" } });
  fireEvent.click(await screen.findByLabelText("下一页匹配"));
  await screen.findByText("第 2 页");
  expect(await screen.findAllByRole("option")).toHaveLength(1);
  fireEvent.keyDown(input, { key: "PageUp" });
  await screen.findByText("第 1 页");
  const options = screen.getAllByRole("option");
  expect(options).toHaveLength(20);
  fireEvent.click(options[19]);
  search.unmount();
  const position = () => navigate.mock.calls[navigate.mock.calls.length - 1][0].messageAnchor;
  expect(position().ordinal).toBe(2);
  const ui = render(reader(2, { anchor: position() }));
  await act(async () => fireEvent.click(button("下一个匹配")));
  expect(position()).toMatchObject({ ordinal: 1, search: { pages: [2], more: false } });
  ui.rerender(reader(1, { anchor: position() }));
  expect(button("下一个匹配")).toHaveProperty("disabled", true);
  await act(async () => fireEvent.click(button("上一个匹配")));
  expect(position()).toMatchObject({ ordinal: 2, search: { pages: [], more: true } });
});

it("切换远端授权后丢弃迟到的下一页，不查询同 ID 的本机会话", async () => {
  const anchor = { requestId: 10, id: "m3", ordinal: 3, grant: "old",
    search: { query: "部署", pages: [], hits: [{ id: "m3", ordinal: 3 }], more: true } };
  const row = { session_id: "same", title: "", timestamp: null, snippet: "部署", ordinal: 2, id: "m2" };
  let resolve!: (r: { items: typeof row[]; has_more: boolean }) => void;
  const search = vi.fn(() => new Promise<{ items: typeof row[]; has_more: boolean }>(end => { resolve = end; }));
  const remote = { origin: "https://example.test", grant: "old", online: true, search };
  const ui = render(reader(3, { anchor, remote }));
  fireEvent.click(button("下一个匹配"));
  expect(search).toHaveBeenCalledWith("部署", "same", 3);
  ui.rerender(reader(3, { anchor, remote: { ...remote, grant: "new" } }));
  await act(async () => resolve({ items: [row], has_more: false }));
  expect(navigate).not.toHaveBeenCalled();
  expect(api.searchHistoryMessages).not.toHaveBeenCalled();
});
