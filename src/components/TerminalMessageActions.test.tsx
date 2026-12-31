import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import TerminalMessageActions from "./TerminalMessageActions";

afterEach(cleanup);

function renderActions(props: Partial<Parameters<typeof TerminalMessageActions>[0]> = {}) {
  return render(
    <TerminalMessageActions
      delivery="queue"
      onDeliveryChange={vi.fn()}
      disableMode={false}
      disableSend={false}
      {...props}
    />,
  );
}

it("uses a popover dialog for help across desktop chat, terminal, and linked inputs", () => {
  const { rerender } = renderActions({ desktop: true, skills: true, expanded: false });
  expect(screen.getByRole("button", { name: "发送" }).title).toBe("发送（Enter）");
  expect(screen.queryByRole("dialog", { name: "输入提示" })).toBeNull();

  let trigger = screen.getByRole("button", { name: "输入提示" });
  expect(trigger.getAttribute("aria-haspopup")).toBe("dialog");
  fireEvent.click(trigger);
  let dialog = screen.getByRole("dialog", { name: "输入提示" });
  expect(within(dialog).getByText("Enter 发送，Shift+Enter 换行。")).toBeTruthy();
  expect(within(dialog).getByText(/输入 \/ 选择技能或指令模板/)).toBeTruthy();
  fireEvent.keyDown(document, { key: "Escape" });
  expect(screen.queryByRole("dialog", { name: "输入提示" })).toBeNull();
  expect(document.activeElement).toBe(trigger);

  rerender(
    <TerminalMessageActions delivery="queue" onDeliveryChange={vi.fn()} disableMode={false} disableSend={false}
      desktop skills />,
  );
  trigger = screen.getByRole("button", { name: "输入提示" });
  expect(trigger.getAttribute("aria-haspopup")).toBe("dialog");
  fireEvent.click(trigger);
  dialog = screen.getByRole("dialog", { name: "输入提示" });
  expect(within(dialog).getByText("可粘贴图片或文件路径。")).toBeTruthy();
  expect(within(dialog).getByText(/输入 \/ 选择技能/)).toBeTruthy();
  fireEvent.click(trigger);
  expect(screen.queryByRole("dialog", { name: "输入提示" })).toBeNull();

  rerender(
    <TerminalMessageActions delivery="queue" onDeliveryChange={vi.fn()} disableMode={false} disableSend={false}
      desktop manualInput expanded={false} />,
  );
  trigger = screen.getByRole("button", { name: "输入提示" });
  fireEvent.click(trigger);
  dialog = screen.getByRole("dialog", { name: "输入提示" });
  expect(within(dialog).getByText("Enter 发送，Shift+Enter 换行。")).toBeTruthy();
  expect(within(dialog).getByText(/终端有草稿时先发送或移走/)).toBeTruthy();
  expect(within(dialog).getByText(/选择本机指令模板/)).toBeTruthy();
  expect(within(dialog).queryByText(/可粘贴图片/)).toBeNull();
});

it("keeps inline toggleable help on non-desktop manual inputs", () => {
  renderActions({ manualInput: true });
  const trigger = screen.getByRole("button", { name: "输入提示" });
  expect(trigger.getAttribute("aria-haspopup")).toBeNull();
  const helpId = trigger.getAttribute("aria-controls")!;
  const help = document.getElementById(helpId)!;
  expect(help.hidden).toBe(true);
  fireEvent.click(trigger);
  expect(help.hidden).toBe(false);
  expect(help.textContent).toContain("终端有草稿时先发送或移走");
  expect(help.textContent).not.toContain("Enter 发送");
  expect(screen.getByRole("button", { name: "发送" }).title).toBe("发送");
});
