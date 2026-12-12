import { beforeEach, expect, it, vi } from "vitest";
import { api } from "../../api";
import { resolveProjectFileLocation } from "./projectFileLocations";

vi.mock("../../api", () => ({ api: { locateProjectFile: vi.fn() } }));
const project = { project: {
  id: "project", name: "Project", git_id: null, name_customized: false,
  visibility: "normal" as const, created_at: "", updated_at: "",
} };

beforeEach(() => { vi.mocked(api.locateProjectFile).mockReset(); });

it("preserves ambiguous roots and sends only a path and cwd for validation", async () => {
  const matches = [{ rootId: "a", path: ["src", "a b.ts"] }, { rootId: "b", path: ["src", "a b.ts"] }];
  vi.mocked(api.locateProjectFile).mockResolvedValue(matches);
  expect(await resolveProjectFileLocation(project, '"src/a b.ts":12:5', "/repo/tools"))
    .toEqual(matches.map(match => ({ ...match, line: 12, column: 5 })));
  expect(api.locateProjectFile).toHaveBeenCalledWith("project", "src/a b.ts", "/repo/tools");
});

it("keeps a Windows drive and quoted spaces, with one-based defaults", async () => {
  vi.mocked(api.locateProjectFile).mockResolvedValue([{ rootId: "a", path: ["x y.ts"] }]);
  const [position] = await resolveProjectFileLocation(project, '"C:\\one\\x y.ts:23"');
  expect(api.locateProjectFile).toHaveBeenCalledWith("project", "C:\\one\\x y.ts", null);
  expect(position).toMatchObject({ line: 23, column: 1 });
  expect((await resolveProjectFileLocation(project, "Makefile"))[0]).toMatchObject({ line: 1, column: 1 });
});

it("rejects URI, multiline input and invalid positions before consulting the filesystem", async () => {
  for (const value of ["file:///a:1", "https://a/b", "vscode://file/a:1", "a\nb:1", "a:0", "a:100000000000000000000:2", "a:3:0"]) {
    await expect(resolveProjectFileLocation(project, value)).rejects.toBeTruthy();
  }
  expect(api.locateProjectFile).not.toHaveBeenCalled();
});
