import { act, cleanup, renderHook, waitFor } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { api } from "../../api";
import { removedTargets } from "../../app/removedTargets";
import { notifyDataChanged } from "../../app/routes";
import type { ProjectFileRoots } from "../../types";
import { useSessionFiles } from "./useSessionFiles";

vi.mock("../../api", () => ({ api: { getProjectFileRoots: vi.fn() } }));

afterEach(() => {
  cleanup();
  removedTargets.projects.delete("files-a");
  vi.mocked(api.getProjectFileRoots).mockReset();
});

function roots(id: string, path: string) {
  return { project: { id }, workspace_paths: [{ id: path, canonical_path: path }] } as ProjectFileRoots;
}

it("shares roots across sessions, coalesces refreshes, and immediately drops removed projects", async () => {
  let finish!: (value: ProjectFileRoots) => void;
  const getRoots = vi.mocked(api.getProjectFileRoots)
    .mockResolvedValueOnce(roots("files-a", "/first"))
    .mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }))
    .mockResolvedValueOnce(roots("files-a", "/latest"));
  const { result, rerender } = renderHook(id => useSessionFiles(id, "files-a", "/src/" + id), { initialProps: "left" });
  await waitFor(() => expect(result.current?.project.workspace_paths[0].id).toBe("/first"));
  rerender("right");
  expect(result.current?.scopeKey).toBe("session:right");
  expect(result.current?.cwd).toBe("/src/right");
  act(() => notifyDataChanged(["sessions"]));
  expect(getRoots).toHaveBeenCalledTimes(1);
  act(() => {
    notifyDataChanged(["projects"]);
    notifyDataChanged(["projects"]);
    notifyDataChanged(["projects"]);
  });
  expect(getRoots).toHaveBeenCalledTimes(2);
  expect(result.current?.project.workspace_paths[0].id).toBe("/first");
  await act(async () => finish(roots("files-a", "/obsolete")));
  expect(getRoots).toHaveBeenCalledTimes(3);
  expect(result.current?.project.workspace_paths[0].id).toBe("/latest");
  removedTargets.projects.add("files-a");
  act(() => notifyDataChanged(["projects"]));
  expect(result.current).toBeNull();
  expect(getRoots).toHaveBeenCalledTimes(3);
});

it("discards late roots after a terminal is rebound or unbound", async () => {
  let finish!: (value: ProjectFileRoots) => void;
  vi.mocked(api.getProjectFileRoots)
    .mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }))
    .mockResolvedValueOnce(roots("files-b", "/active"));
  const { result, rerender } = renderHook((id: string | null) => useSessionFiles(id, id, null),
    { initialProps: "files-a" as string | null });
  rerender("files-b");
  await waitFor(() => expect(result.current?.scopeKey).toBe("session:files-b"));
  await act(async () => finish(roots("files-a", "/stale")));
  expect(result.current?.project.workspace_paths[0].id).toBe("/active");
  rerender(null);
  expect(result.current).toBeNull();
});
