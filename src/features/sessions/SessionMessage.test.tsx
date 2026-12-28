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

it.each([true, false])("同步到达的中间和最终回复首帧就能完整阅读和复制（final=%s）", turnFinal => {
  vi.useFakeTimers();
  const text = "长文。".repeat(2000) + "结束标记";
  const { rerender } = render(<SessionMessage msg={{ ...msg(text), turnFinal }} chat animate />);
  const body = screen.getByText(text, { selector: ".body" });
  expect(body.getAttribute("aria-live")).toBe("polite");
  expect(screen.getByRole("button", { name: "复制消息" })).toBeTruthy();
  expect(screen.queryByRole("button", { name: "立即显示完整消息" })).toBeNull();
  rerender(<SessionMessage msg={msg("新回复")} animate chat />);
  act(() => vi.advanceTimersByTime(2500));
  expect(body.textContent).toBe("新回复");
  expect(vi.getTimerCount()).toBe(0);
});

it("历史与用户消息不作为新到达的回复播报", () => {
  const { rerender } = render(<SessionMessage msg={msg(LONG)} chat />);
  expect(screen.getByText(LONG, { selector: ".body" }).getAttribute("aria-live")).toBeNull();
  rerender(<SessionMessage msg={msg(LONG, "user")} animate chat />);
  expect(screen.getByText(LONG, { selector: ".body" }).getAttribute("aria-live")).toBeNull();
});

it("代码、表格和 emoji 一次呈现，回复到达后即可操作代码块", () => {
  const content = "开头👩‍💻\n\n```ts\nconst answer = 42;\nconsole.log(answer);\n```\n\n| 名称 | 数值 |\n| --- | --- |\n| 完整表格 | 42 |\n\n结束";
  const { container } = render(<SessionMessage msg={msg(content)} animate chat />);
  expect(container.querySelector("pre")?.textContent).toBe("const answer = 42;\nconsole.log(answer);\n");
  expect(screen.getByRole("table").textContent).toContain("完整表格42");
  expect(screen.getByText("开头👩‍💻")).toBeTruthy();
  expect(screen.getByText("结束")).toBeTruthy();
  expect(screen.getByRole("button", { name: "复制代码" })).toBeTruthy();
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
