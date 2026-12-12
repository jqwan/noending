import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { invoke } from "@tauri-apps/api/core";
import WorkspaceLinksSettings from "./WorkspaceLinksSettings";

vi.mock("@tauri-apps/api/core", async origin => ({ ...await origin<typeof import("@tauri-apps/api/core")>(), invoke: vi.fn() }));
const call = vi.mocked(invoke);
const empty = { links: [], invitation: null, pending: null };
const expires_at = new Date(Date.now() + 240000).toISOString();
const pending = { id: "pair-id", name: "办公电脑", incoming: true, approved: false, expires_at, verification: "048129" };
const card = { id: "local-session-123", title: "项目复核", project: "研发" };
const link = { id: "pair-id", name: "办公电脑", online: true, shared: [], contacts: [], queued: 2 };
const paired = { ...empty, links: [link] };
const shared = (wake: boolean) => ({ ...empty, links: [{ ...link, shared: [{ ...card, wake }] }] });
async function click(name: string) {
  const button = await screen.findByRole("button", { name });
  await act(async () => { fireEvent.click(button); });
}
const type = (name: string, value: string) => fireEvent.change(screen.getByRole("textbox", { name }), { target: { value } });

beforeEach(() => { call.mockReset(); });
afterEach(() => { cleanup(); vi.useRealTimers(); });

it("pairs by showing the one-use code, verifying both sides and retaining approval on remount", async () => {
  const approved = { ...empty, pending: { ...pending, approved: true } };
  call.mockResolvedValueOnce(empty)
    .mockResolvedValueOnce({ ...empty, invitation: { code: "NE1.private", expires_at } })
    .mockResolvedValueOnce({ ...empty, pending })
    .mockResolvedValueOnce(approved).mockResolvedValueOnce(approved).mockResolvedValueOnce(paired);
  const view = render(<WorkspaceLinksSettings enabled canInvite />);
  await click("邀请工作区");
  expect(call).toHaveBeenCalledWith("workspace_links", {});
  type("本机名称", "  个人电脑  ");
  await click("生成邀请码");
  await screen.findByText("NE1.private");
  expect(call).toHaveBeenLastCalledWith("workspace_link_edit", { edit: { type: "invite", name: "个人电脑" } });
  await click("刷新工作区互联");
  await screen.findByText("048129");
  expect(screen.queryByText("NE1.private")).toBeNull();
  await click("验证码一致，确认配对");
  await screen.findByText(/等待对方确认/);
  expect(call).toHaveBeenLastCalledWith("workspace_link_edit", { edit: { type: "decide", id: "pair-id", accept: true } });
  view.unmount();
  render(<WorkspaceLinksSettings enabled canInvite />);
  await screen.findByText(/等待对方确认/);
  expect(screen.queryByRole("button", { name: "验证码一致，确认配对" })).toBeNull();
  await click("刷新工作区互联");
  const links = await screen.findByRole("region", { name: "已配对工作区" });
  expect(within(links).getByText("办公电脑")).toBeTruthy();
  expect(screen.queryByText("048129")).toBeNull();
});

it("can join without a Serve address, retains failed input and lets the joining side reject a mismatch", async () => {
  call.mockResolvedValueOnce(empty).mockRejectedValueOnce("邀请码已过期")
    .mockResolvedValueOnce({ ...empty, pending: { ...pending, incoming: false } }).mockResolvedValueOnce(empty);
  render(<WorkspaceLinksSettings enabled canInvite={false} />);
  expect(await screen.findByRole("button", { name: "邀请工作区" })).toHaveProperty("disabled", true);
  await click("加入工作区");
  type("本机名称", "笔记本");
  type("工作区邀请码", " NE1.join ");
  await click("请求加入");
  await screen.findByText("邀请码已过期");
  expect(screen.getByLabelText("工作区邀请码")).toHaveProperty("value", " NE1.join ");
  type("工作区邀请码", " NE1.new ");
  await click("请求加入");
  await screen.findByText("048129");
  expect(call).toHaveBeenLastCalledWith("workspace_link_edit", { edit: { type: "join", name: "笔记本", code: "NE1.new" } });
  expect(screen.getByRole("button", { name: "验证码一致，确认配对" })).toBeTruthy();
  await click("拒绝配对");
  await screen.findByRole("button", { name: "加入工作区" });
  expect(call).toHaveBeenLastCalledWith("workspace_link_edit", { edit: { type: "decide", id: "pair-id", accept: false } });
});

it("does not accept an expired verification, and can cancel a pending pairing while offline", async () => {
  call.mockResolvedValueOnce({ ...empty, pending: { ...pending, expires_at: "2000-01-01T00:00:00Z" } })
    .mockResolvedValueOnce(empty);
  render(<WorkspaceLinksSettings enabled={false} canInvite={false} />);
  await screen.findByText("配对已过期");
  expect(screen.queryByRole("button", { name: "验证码一致，确认配对" })).toBeNull();
  await click("取消工作区配对");
  expect(await screen.findByRole("button", { name: "加入工作区" })).toHaveProperty("disabled", true);
  expect(call).toHaveBeenLastCalledWith("workspace_link_edit", { edit: { type: "cancel" } });
});

it("previews the exact local card, defaults to mail only, and binds wake and removal to that session and pairing", async () => {
  let release!: (value: unknown) => void;
  call.mockResolvedValueOnce(paired)
    .mockImplementationOnce(() => new Promise(resolve => { release = resolve; }))
    .mockResolvedValueOnce([card]).mockResolvedValueOnce(shared(false))
    .mockResolvedValueOnce(shared(true)).mockResolvedValueOnce(paired);
  render(<WorkspaceLinksSettings enabled canInvite />);
  await screen.findByText("办公电脑");
  await click("刷新工作区互联");
  await click("管理 办公电脑 的互联");
  await click("添加共享会话");
  await click("选择 项目复核");
  expect(call).toHaveBeenLastCalledWith("workspace_link_candidates", { query: "" });
  expect(screen.getByText("local-session-123")).toBeTruthy();
  expect(screen.getByText("研发")).toBeTruthy();
  expect(screen.getByLabelText("允许来信唤醒本机内嵌终端")).toHaveProperty("checked", false);
  await click("确认共享");
  const wake = await screen.findByLabelText("允许 项目复核 来信唤醒");
  expect(call).toHaveBeenLastCalledWith("workspace_link_edit", {
    edit: { type: "share", id: link.id, session: card.id, wake: false },
  });
  await act(async () => release(empty));
  expect(screen.getByLabelText("允许 项目复核 来信唤醒")).toBe(wake);
  fireEvent.click(wake);
  await waitFor(() => expect(wake).toHaveProperty("checked", true));
  expect(call).toHaveBeenLastCalledWith("workspace_link_edit", {
    edit: { type: "share", id: link.id, session: card.id, wake: true },
  });
  await click("停止共享 项目复核");
  await click("确认停止共享");
  await screen.findByText("尚未共享本机会话。");
  expect(call).toHaveBeenLastCalledWith("workspace_link_edit", { edit: { type: "unshare", id: link.id, session: card.id } });
});

it("requires an explicit local revocation and shows the unsent count even with networking off", async () => {
  call.mockResolvedValueOnce(paired).mockResolvedValueOnce(empty);
  render(<WorkspaceLinksSettings enabled={false} canInvite={false} />);
  await click("管理 办公电脑 的互联");
  await click("撤销配对");
  expect(screen.getByText(/待投递的 2 封信/)).toBeTruthy();
  await click("取消");
  expect(call).toHaveBeenCalledTimes(1);
  await click("撤销配对");
  await click("确认撤销配对");
  await waitFor(() => expect(screen.queryByText("办公电脑")).toBeNull());
  expect(call).toHaveBeenLastCalledWith("workspace_link_edit", { edit: { type: "revoke", id: link.id } });
});
