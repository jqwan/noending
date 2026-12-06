import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import Router, { prepareRouteModule } from "./Router";
import type { AgentTool } from "../types";

const { detail, conversation, terminal, skill } = vi.hoisted(() => ({
  detail: vi.fn(() => <div>detail</div>),
  conversation: vi.fn(() => <div>conversation</div>),
  terminal: vi.fn(() => <div>terminal</div>),
  skill: vi.fn((_props: Record<string, unknown>) => <div>skill detail</div>),
}));
vi.mock("../features/sessions/SessionDetailView", () => ({ default: detail, sessionDetailCache: new Map() }));
vi.mock("../features/sessions/SessionConversationView", () => ({ default: conversation }));
vi.mock("../features/sessions/SessionTerminalView", () => ({ default: terminal }));
vi.mock("../features/skills/SkillDetailView", () => ({ default: skill }));
vi.mock("../features/packages/PackageDetailView", () => ({ default: () => <div>已预载的插件包详情</div> }));
vi.mock("../features/teams/TeamsRolesView", () => ({ default: () => <div>已预载的团队与模板看板</div> }));
vi.mock("../features/teams/TeamDetailView", () => ({ default: () => <div>已预载的团队详情</div> }));
vi.mock("../features/teams/RoleTemplateDetailView", () => ({ default: () => <div>已预载的模板详情</div> }));
vi.mock("../features/sessions/NewSessionView", () => ({
  default: ({ agent, projectId, preferArchive }: { agent?: AgentTool; projectId?: string; preferArchive?: boolean }) => (
    <div>
      <output aria-label="新会话预置">{`${agent ?? ""}:${projectId ?? ""}:${preferArchive ?? ""}`}</output>
      <input aria-label="首条消息" defaultValue="" />
    </div>
  ),
}));

beforeEach(() => vi.clearAllMocks());
afterEach(cleanup);

it("routes new-session presets and resets the draft when any preset changes", async () => {
  const navigate = vi.fn();
  const goBack = vi.fn();
  const { rerender } = render(<Router route={{ view: "new-session", agent: "codex" }} navigate={navigate} goBack={goBack} actionSeq={0} />);
  expect((screen.getByLabelText("新会话预置")).textContent).toBe("codex::");
  for (const preset of [
    { agent: "claude_code" as const },
    { agent: "claude_code" as const, projectId: "p1" },
    { agent: "claude_code" as const, projectId: "p1", preferArchive: true },
  ]) {
    fireEvent.change(screen.getByLabelText("首条消息"), { target: { value: "之前的草稿" } });
    rerender(<Router route={{ view: "new-session", ...preset }} navigate={navigate} goBack={goBack} actionSeq={0} />);
    await waitFor(() => expect(screen.getByLabelText("新会话预置").textContent).toBe(`${preset.agent}:${preset.projectId ?? ""}:${preset.preferArchive ?? ""}`));
    expect((screen.getByLabelText("首条消息") as HTMLInputElement).value).toBe("");
  }
});

it("dispatches session overview, conversation and terminal routes with their identities", async () => {
  const navigate = vi.fn();
  const goBack = vi.fn();
  const props = { navigate, goBack, actionSeq: 0 };
  const sessionRoute = { view: "session" as const, sessionId: "s1", initialTitle: "T", initialTool: "codex" as const };
  const { rerender } = render(<Router route={sessionRoute} {...props} />);
  await waitFor(() => expect(detail).toHaveBeenLastCalledWith(expect.objectContaining({ sessionId: "s1", initialTitle: "T", initialTool: "codex", navigate }), expect.anything()));
  expect(conversation).not.toHaveBeenCalled();

  const messageAnchor = { id: "m1", requestId: 1 };
  rerender(<Router route={{ ...sessionRoute, entry: "conversation", initialTotal: 12, messageAnchor }} {...props} />);
  await waitFor(() => expect(conversation).toHaveBeenLastCalledWith(expect.objectContaining({ sessionId: "s1", initialTitle: "T", initialTool: "codex", initialTotal: 12, messageAnchor, navigate }), expect.anything()));
  rerender(<Router route={{ view: "terminal", terminalId: "t1", initialTitle: "T", initialTool: "codex", initialSessionId: "s1" }} {...props} />);
  await waitFor(() => expect(terminal).toHaveBeenLastCalledWith(expect.objectContaining({ terminalId: "t1", initialTitle: "T", initialTool: "codex", initialSessionId: "s1", navigate }), expect.anything()));
});

it("dispatches the skill detail route", async () => {
  const navigate = vi.fn();
  const goBack = vi.fn();
  render(<Router route={{ view: "skill", resourceId: "skill1", initialTitle: "docs" }} navigate={navigate} goBack={goBack} actionSeq={0} />);
  await waitFor(() => expect(skill).toHaveBeenCalled());
});

it.each([
  [{ view: "package" as const, packageId: "package-1" }, "已预载的插件包详情"],
  [{ view: "team-roles" as const }, "已预载的团队与模板看板"],
  [{ view: "team" as const, teamId: "team-1" }, "已预载的团队详情"],
  [{ view: "role-template" as const, templateId: "template-1" }, "已预载的模板详情"],
])("renders the prepared %j route on its first commit", async (route, expected) => {
  await prepareRouteModule(route);
  render(<Router route={route} navigate={vi.fn()} goBack={vi.fn()} actionSeq={0} />);
  expect(screen.getByText(expected)).toBeTruthy();
});
