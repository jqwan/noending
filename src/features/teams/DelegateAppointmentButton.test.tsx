import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { api } from "../../api";
import { clearReadResources } from "../../hooks/readResource";
import type { SessionListItem, Team, TeamPosition } from "../../types";
import { DelegateAppointmentButton } from "./DelegateAppointmentButton";
import { teamResource } from "./teamResources";

vi.mock("../../api", () => ({ api: { listSessions: vi.fn(), changeTeam: vi.fn() } }));

const position: TeamPosition = {
  id: "seat", revision: "seat-v1", name: "项目负责人", kind: "project_lead", target_id: "project",
  description: "", prompt: "", members: [], template: null, customized: false,
};
const team: Team = { id: "team", revision: "v1", name: "工作区", description: "", guidelines: "", positions: [position] };
function session(id: string, title: string): SessionListItem {
  return {
    id, title, agent: "codex", archived_at: null, cwd: null, started_at: null, last_activity_at: null,
    last_conversation_at: null, source_kind: "file", project_id: null, workspace_path_id: null,
    root_native_session_id: id, latest_message_seq: 1,
  };
}
function Workspace({ initial = team }: { initial?: Team }) {
  const current = teamResource.useValue(team.id) ?? initial;
  return <DelegateAppointmentButton team={current} position={current.positions[0]} />;
}
beforeEach(() => { vi.resetAllMocks(); clearReadResources(); });
afterEach(cleanup);

it("selects a specific session by ID, then reopens the saved grant and revokes it at its new revision", async () => {
  const sessions = [session("first", "日常会话"), session("second", "日常会话")];
  vi.mocked(api.listSessions).mockResolvedValue(sessions);
  vi.mocked(api.changeTeam).mockImplementation(async (_version, edit) => {
    if (edit.action !== "delegate_appointment") throw Error("unexpected edit");
    return { ...team, revision: edit.session_id ? "v2" : "v3", positions: [{ ...position, delegated_session_id: edit.session_id }] };
  });
  render(<Workspace />);
  fireEvent.click(screen.getByRole("button", { name: "委托任命 · 项目负责人" }));
  expect((screen.getByRole("button", { name: "确认委托" }) as HTMLButtonElement).disabled).toBe(true);
  await screen.findByRole("radio", { name: /日常会话 · first/ });
  expect(api.listSessions).toHaveBeenCalledWith(undefined, undefined, "unarchived");
  fireEvent.change(screen.getByRole("textbox", { name: "搜索受托会话" }), { target: { value: "SECOND" } });
  expect(screen.queryByRole("radio", { name: /first/ })).toBeNull();
  fireEvent.click(screen.getByRole("radio", { name: /日常会话 · second/ }));
  fireEvent.click(screen.getByRole("button", { name: "确认委托" }));
  await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  expect(api.changeTeam).toHaveBeenCalledWith({ id: "team", revision: "v1" }, {
    action: "delegate_appointment", position_id: "seat", session_id: "second",
  });

  fireEvent.click(screen.getByRole("button", { name: "管理任命委托 · 项目负责人" }));
  expect(screen.getByText("当前受托会话 · 日常会话（second）")).toBeTruthy();
  expect((screen.getByRole("radio", { name: /second/ }) as HTMLInputElement).checked).toBe(true);
  fireEvent.click(screen.getByRole("button", { name: "撤销委托" }));
  await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  expect(api.changeTeam).toHaveBeenCalledWith({ id: "team", revision: "v2" }, {
    action: "delegate_appointment", position_id: "seat", session_id: null,
  });
  expect(screen.getByRole("button", { name: "委托任命 · 项目负责人" })).toBeTruthy();
});

it("can replace an unavailable delegate after retrying the session list", async () => {
  vi.mocked(api.listSessions).mockRejectedValueOnce(Error("暂时离线")).mockResolvedValue([session("next", "交接会话")]);
  vi.mocked(api.changeTeam).mockResolvedValue(team);
  render(<Workspace initial={{ ...team, positions: [{ ...position, delegated_session_id: "previous" }] }} />);
  fireEvent.click(screen.getByRole("button", { name: "管理任命委托 · 项目负责人" }));
  await screen.findByText(/暂时离线/);
  expect(screen.getByText("当前受托会话 · previous")).toBeTruthy();
  expect((screen.getByRole("button", { name: "撤销委托" }) as HTMLButtonElement).disabled).toBe(false);
  fireEvent.click(screen.getByRole("button", { name: "重试读取" }));
  fireEvent.click(await screen.findByRole("radio", { name: /交接会话/ }));
  fireEvent.click(screen.getByRole("button", { name: "更换受托会话" }));
  await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  expect(api.changeTeam).toHaveBeenCalledWith({ id: "team", revision: "v1" }, {
    action: "delegate_appointment", position_id: "seat", session_id: "next",
  });
});
