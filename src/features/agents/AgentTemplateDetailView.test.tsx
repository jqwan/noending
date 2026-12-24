import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { api } from "../../api";
import { clearReadResources } from "../../hooks/readResource";
import AgentTemplateDetailView from "./AgentTemplateDetailView";

vi.mock("../../api", () => ({ api: { listAgentTemplates: vi.fn(), saveAgentTemplate: vi.fn() } }));

afterEach(() => {
  cleanup();
  clearReadResources();
});

it("edits only the guide and leaves the content empty when the user clears it", async () => {
  const template = { id: "review", revision: "v1", name: "验收模板", documents: { agents: "核对需求" } };
  vi.mocked(api.listAgentTemplates).mockResolvedValue({ templates: [template], unreadable_templates: [] });
  vi.mocked(api.saveAgentTemplate).mockImplementation(async input => ({ ...template, ...input, revision: "v2" }));
  render(<AgentTemplateDetailView templateId={template.id} />);
  const guide = within(await screen.findByRole("region", { name: "AGENTS.md" }));
  expect(guide.getByText("核对需求")).toBeTruthy();

  fireEvent.click(screen.getByRole("button", { name: "编辑运行指南模板" }));
  const dialog = within(screen.getByRole("dialog", { name: "编辑运行指南模板" }));
  expect(dialog.getAllByRole("textbox")).toHaveLength(2);
  expect(dialog.getByLabelText("模板名称")).toHaveProperty("value", template.name);
  const editor = dialog.getByLabelText("AGENTS.md");
  expect(editor).toHaveProperty("value", "核对需求");
  fireEvent.change(editor, { target: { value: "   " } });
  fireEvent.click(dialog.getByRole("button", { name: "保存" }));
  await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  expect(api.saveAgentTemplate).toHaveBeenCalledWith(
    { name: template.name, documents: { agents: null } },
    { id: template.id, revision: template.revision },
  );
  expect(guide.getByText("尚未填写运行指南。")).toBeTruthy();
});
