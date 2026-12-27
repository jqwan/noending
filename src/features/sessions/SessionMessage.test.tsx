import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import SessionMessage, { looksLikeMarkdown } from "./SessionMessage";
import type { SessionMessageData } from "./SessionMessage";

vi.mock("../../components/Toast", () => ({ showToast: vi.fn() }));

afterEach(() => { cleanup(); vi.useRealTimers(); vi.unstubAllGlobals(); });

const LONG = "第一段说明。".repeat(50) + "结尾标记";
const MD = "## 小节\n\n- 一\n- 二";

function msg(content: string, role: SessionMessageData["role"] = "assistant"): SessionMessageData {
  return {
    sequence: 7,
    role,
    content,
    ts: null,
    who: role === "user" ? "用户" : "Codex",
    turnFinal: true,
  };
}

function renderMessage(content: string, role: SessionMessageData["role"] = "assistant") {
  return render(<SessionMessage msg={msg(content, role)} />);
}

it("普通长消息在列表截断，在弹窗显示全文且不提供 Markdown 预览", () => {
  render(<SessionMessage msg={msg(LONG)} ordinal={3} />);

  // 列表只显示截断内容，用明确的查看按钮打开全文。
  expect(screen.queryByText("结尾标记")).toBeNull();
  expect(screen.queryByRole("dialog")).toBeNull();
  expect(screen.getByText("#3")).toBeTruthy();
  expect(screen.queryByText("#7")).toBeNull();

  fireEvent.click(screen.getByText(/^第一段说明/));
  expect(screen.queryByRole("dialog")).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "查看全文" }));

  const dialog = screen.getByRole("dialog");
  expect(within(dialog).queryByRole("button", { name: "预览" })).toBeNull();
  expect(within(dialog).getByRole("heading", { name: "Codex · #3" })).toBeTruthy();
  expect(within(dialog).getByText(/结尾标记/)).toBeTruthy();
});

it("没有可读文本的消息不开弹窗", () => {
  renderMessage("   ");

  expect(screen.getByText("（该消息没有可读文本）")).toBeTruthy();
  fireEvent.click(screen.getByText("（该消息没有可读文本）"));
  expect(screen.queryByRole("dialog")).toBeNull();
});

it("气泡和弹窗都显示 Markdown，且不注入原始 HTML", () => {
  // 转录是我们不控制的内容：raw HTML 不渲染，a / img 都退化成文字。
  const { container } = renderMessage(MD + "\n\n<script>window.__pwned = 1</script>\n\n[链接](https://example.invalid/a) ![图](https://example.invalid/b.png)");
  const bubble = screen.getByRole("article");
  expect(within(bubble).getByRole("heading", { name: "小节" })).toBeTruthy();
  expect(within(bubble).getAllByRole("listitem")).toHaveLength(2);
  expect(bubble.textContent).not.toContain("##");
  expect(container.querySelector("script")).toBeNull();
  fireEvent.click(within(bubble).getByRole("button", { name: "查看完整消息" }));

  const dialog = screen.getByRole("dialog");
  expect(within(dialog).getByRole("button", { name: "预览" }).getAttribute("aria-pressed")).toBe("true");
  expect(within(dialog).getByRole("heading", { name: "小节" })).toBeTruthy();
  expect(dialog.querySelector("script")).toBeNull();
  expect(dialog.querySelector("a")).toBeNull();
  expect(dialog.querySelector("img")).toBeNull();
  expect(within(dialog).getByText("链接")).toBeTruthy();
});

it("looksLikeMarkdown 认代码块 / 标题 / 列表，不认普通句子", () => {
  expect(looksLikeMarkdown("```ts\nconst a = 1;\n```")).toBe(true);
  expect(looksLikeMarkdown("## 小节")).toBe(true);
  expect(looksLikeMarkdown("- 一条")).toBe(true);
  expect(looksLikeMarkdown("就是一段普通的话，没有别的。")).toBe(false);
});

it.each([true, false])("新助手回复逐步显示、通知布局且中间/最终同速（final=%s）", turnFinal => {
  vi.useFakeTimers();
  const onReveal = vi.fn();
  const text = "快速显示这是一条新的助手回复，结束标记。";
  const { container } = render(<SessionMessage msg={{ ...msg(text), turnFinal }} animate chat onReveal={onReveal} />);
  const body = screen.getByRole("button", { name: "立即显示完整消息" });
  expect(body.textContent).toBe("");
  act(() => vi.advanceTimersByTime(16));
  expect(body.textContent).toBe("快速显示");
  expect(onReveal).toHaveBeenCalled();
  const first = onReveal.mock.calls.length;
  act(() => vi.advanceTimersByTime(16));
  expect(body.textContent).toBe("快速显示这是一条");
  expect(onReveal.mock.calls.length).toBeGreaterThan(first);
  act(() => vi.advanceTimersByTime(2400));
  expect(body.textContent).toBe(text);
  expect(body.getAttribute("aria-busy")).toBeNull();
  expect(container.querySelector(".message-reveal-cursor")).toBeNull();
  expect(screen.getByRole("status").textContent).toBe(text);
});

it.each(["click", "Enter", " "])("%s 可立即完成动画且不会打开弹窗或被后续计时倒退", action => {
  vi.useFakeTimers();
  render(<SessionMessage msg={msg(LONG)} animate chat />);
  const body = screen.getByRole("button", { name: "立即显示完整消息" });
  act(() => vi.advanceTimersByTime(16));
  if (action === "click") fireEvent.click(body);
  else fireEvent.keyDown(body, { key: action });
  expect(body.textContent).toBe(LONG);
  expect(screen.queryByRole("dialog")).toBeNull();
  act(() => vi.advanceTimersByTime(64));
  expect(body.textContent).toBe(LONG);
  fireEvent.click(body);
  expect(screen.queryByRole("dialog")).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "查看完整消息" }));
  expect(within(screen.getByRole("dialog")).getByText(LONG)).toBeTruthy();
});

it("历史与用户消息不播放，聊天长正文不再截断", () => {
  vi.useFakeTimers();
  const onReveal = vi.fn();
  const { rerender } = render(<SessionMessage msg={msg(LONG)} chat onReveal={onReveal} />);
  expect(screen.getByText(LONG, { selector: ".body" })).toBeTruthy();
  expect(screen.queryByRole("status")).toBeNull();
  rerender(<SessionMessage msg={msg(LONG, "user")} animate chat onReveal={onReveal} />);
  expect(screen.getByText(LONG, { selector: ".body" })).toBeTruthy();
  expect(screen.getByText(LONG, { selector: ".body" }).getAttribute("aria-busy")).toBeNull();
  expect(onReveal).not.toHaveBeenCalled();
});

it("追加正文从已显示位置继续，替换消息取消旧动画，卸载清理计时", () => {
  vi.useFakeTimers();
  const onReveal = vi.fn();
  const { rerender, unmount } = render(<SessionMessage msg={msg("abcdefgh")} animate onReveal={onReveal} />);
  act(() => vi.advanceTimersByTime(16));
  expect(screen.getByRole("button").textContent).toBe("abcd");
  rerender(<SessionMessage msg={msg("abcdefghijklmnop")} animate onReveal={onReveal} />);
  expect(screen.getByRole("button").textContent).toBe("abcd");
  act(() => vi.advanceTimersByTime(16));
  expect(screen.getByRole("button").textContent).toBe("abcdefgh");
  rerender(<SessionMessage msg={{ ...msg("替换后的消息正文"), sequence: 8 }} animate onReveal={onReveal} />);
  expect(screen.getByRole("button").textContent).toBe("");
  act(() => vi.advanceTimersByTime(16));
  expect(screen.getByRole("button").textContent).toBe("替换后的");
  unmount();
  const calls = onReveal.mock.calls.length;
  act(() => vi.advanceTimersByTime(2400));
  expect(onReveal.mock.calls).toHaveLength(calls);
  expect(vi.getTimerCount()).toBe(0);
});

it("代码和表格按完整块出现，emoji不被拆断", () => {
  vi.useFakeTimers();
  const content = "开头👩‍💻\n\n```ts\nconst answer = 42;\nconsole.log(answer);\n```\n\n| 名称 | 数值 |\n| --- | --- |\n| 完整表格 | 42 |\n\n结束";
  const { container } = render(<SessionMessage msg={msg(content)} animate chat />);
  const body = screen.getByRole("button");
  act(() => vi.advanceTimersByTime(16));
  expect(body.textContent).toBe("开头👩‍💻");
  expect(container.querySelector("pre")).toBeNull();
  expect(within(body).queryByRole("table")).toBeNull();
  act(() => vi.advanceTimersByTime(16));
  expect(container.querySelector("pre")?.textContent).toBe("const answer = 42;\nconsole.log(answer);\n");
  expect(within(body).getByRole("table").textContent).toContain("完整表格42");
  act(() => vi.advanceTimersByTime(16));
  expect(body.textContent).toContain("结束");
});

it("长文加速在有限时间内完整显示而不是在240字截断", () => {
  vi.useFakeTimers();
  const content = "长文。".repeat(2000) + "结束标记";
  render(<SessionMessage msg={msg(content)} animate chat />);
  const body = screen.getByRole("button");
  act(() => vi.advanceTimersByTime(16));
  expect(body.textContent?.length).toBeGreaterThan(4);
  expect(body.textContent?.length).toBeLessThan(content.length);
  act(() => vi.advanceTimersByTime(2400));
  expect(body.textContent).toBe(content);
  expect(screen.queryByRole("button", { name: "立即显示完整消息" })).toBeNull();
});

it("减少动态效果立即显示全文，偏好在播放中改变也停止计时", () => {
  vi.useFakeTimers();
  let reduced = true;
  let change: () => void = () => {};
  vi.stubGlobal("matchMedia", () => ({
    get matches() { return reduced; },
    addEventListener: (_event: string, cb: () => void) => { change = cb; },
    removeEventListener: vi.fn(),
  }));
  const { rerender } = render(<SessionMessage msg={msg(LONG)} animate chat />);
  expect(screen.getByText(LONG, { selector: ".body" })).toBeTruthy();
  expect(vi.getTimerCount()).toBe(0);
  act(() => { reduced = false; change(); });
  rerender(<SessionMessage msg={{ ...msg(LONG), sequence: 8 }} animate chat />);
  act(() => vi.advanceTimersByTime(16));
  expect(screen.getByRole("button").textContent).not.toBe(LONG);
  act(() => { reduced = true; change(); });
  expect(screen.getByText(LONG, { selector: ".body" })).toBeTruthy();
  expect(vi.getTimerCount()).toBe(0);
});

it("整条复制保留 Markdown，复制代码仅取原代码，换行与着色不改内容", async () => {
  const source = 'function sum(a: number) {\n  return a + 2; // 保留缩进\n}';
  const text = '示例\n\n```typescript\n' + source + '\n```';
  const writeText = vi.fn().mockResolvedValue(undefined);
  vi.stubGlobal("navigator", { clipboard: { writeText } });
  const { container } = render(<SessionMessage msg={msg(text)} chat />);
  const pre = container.querySelector("pre")!;
  expect(pre.textContent).toBe(source + "\n");
  expect(pre.querySelector('[data-syntax="keyword"]')?.textContent).toBe("function");
  const toggle = screen.getByRole("button", { name: "代码自动换行" });
  fireEvent.click(toggle);
  expect(toggle.getAttribute("aria-pressed")).toBe("true");
  expect(pre.textContent).toBe(source + "\n");
  await act(async () => fireEvent.click(screen.getByRole("button", { name: "复制代码" })));
  expect(writeText).toHaveBeenCalledWith(source);
  await act(async () => fireEvent.click(screen.getByRole("button", { name: "复制消息" })));
  expect(writeText).toHaveBeenLastCalledWith(text);
  expect(screen.queryByRole("dialog")).toBeNull();
});
