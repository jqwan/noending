import { beforeEach, expect, it, vi } from "vitest";
import { invoke } from "@tauri-apps/api/core";
import { api } from "./api";
import { EVT_REMOVED, removedTargets, type RemovedTargets } from "./app/removedTargets";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));
beforeEach(() => {
  vi.mocked(invoke).mockReset();
  Object.values(removedTargets).forEach(ids => ids.clear());
});

const impact = { revision: "v1", delete_tasks: [{id:"one",title:"随项目删除"}], unlink_tasks: [{id:"two",title:"解除关联"}] };
it("previews deletion against the whole project set without invalidating routes", async () => {
  vi.mocked(invoke).mockResolvedValueOnce(impact);
  await expect(api.projectDeletionImpact(["p","q"])).resolves.toEqual(impact);
  expect(invoke).toHaveBeenCalledWith("project_deletion_impact", {projectIds:["p","q"]});
  expect(removedTargets.projects.size).toBe(0);
  expect(removedTargets.workstreams.size).toBe(0);
});
const cases = [
  { command: "permanently_delete_session", args: { sessionId: "s" }, run: () => api.permanentlyDeleteSession("s"),
    result: { purged: true, terminal_ids: ["t1", "t2"] }, removed: { sessionIds: ["s"], terminalIds: ["t1", "t2"] } },
  { command: "delete_workstream_permanently", args: { workstreamId: "w" }, run: () => api.deleteWorkstreamPermanently("w"),
    result: undefined, removed: { workstreamIds: ["w"] } },
  { command: "delete_projects_permanently", args: { projectIds: ["p","q"], impact }, run: () => api.deleteProjectsPermanently(["p","q"], impact),
    result: { warnings: [] }, removed: { projectIds: ["p","q"], workstreamIds: ["one"] } },
];

it.each(cases)("publishes invalidation on $command success and retains targets on failure", async ({ command, args, run, result, removed }) => {
  const listener = vi.fn();
  window.addEventListener(EVT_REMOVED, listener);
  try {
    vi.mocked(invoke).mockRejectedValueOnce(new Error("delete failed"));
    await expect(run()).rejects.toThrow("delete failed");
    expect(listener).not.toHaveBeenCalled();
    expect(Object.values(removedTargets).flatMap(ids => [...ids])).toEqual([]);

    let complete!: (value: unknown) => void;
    vi.mocked(invoke).mockReturnValueOnce(new Promise(resolve => { complete = resolve; }));
    const request = run();
    expect(listener).not.toHaveBeenCalled();
    complete(result);
    await request;
    expect(invoke).toHaveBeenLastCalledWith(command, args);
    expect(listener).toHaveBeenCalledOnce();
    const event = listener.mock.calls[0][0] as CustomEvent<RemovedTargets>;
    expect(event.detail).toMatchObject(removed);
  } finally { window.removeEventListener(EVT_REMOVED, listener); }
});

it("queries active operation presence without submitting work", async () => {
  const result = [{id:"queued",kind:"sync",state:"queued",targets:[{kind:"session",id:"one"}],agent:null}];
  vi.mocked(invoke).mockResolvedValue(result);
  await expect(api.getOperationStatus()).resolves.toEqual(result);
  expect(vi.mocked(invoke).mock.calls).toEqual([["get_operation_status"]]);
});

it("uses trusted user commands with independent task and item revisions", async () => {
  const args = {task_id:"task",item_id:"work",revision:3,status:"completed"};
  await api.taskProjects();
  await api.taskRead("task_get",{task_id:"task"});
  await api.taskWrite("item_update",args,"request");
  expect(vi.mocked(invoke).mock.calls).toEqual([
    ["task_projects"],
    ["task_read",{name:"task_get",args:{task_id:"task"}}],
    ["task_write",{name:"item_update",args,requestId:"request"}],
  ]);
  vi.mocked(invoke).mockResolvedValue(undefined);
});

it("cleans directory registrations without invalidating the surviving project", async () => {
  vi.mocked(invoke).mockResolvedValue(2);
  const listener = vi.fn();
  window.addEventListener(EVT_REMOVED, listener);
  try {
    await expect(api.cleanMissingProjectPaths("project")).resolves.toBe(2);
    expect(invoke).toHaveBeenCalledWith("clean_missing_project_paths", { projectId: "project" });
    expect(listener).not.toHaveBeenCalled();
    expect(removedTargets.projects.has("project")).toBe(false);
  } finally { window.removeEventListener(EVT_REMOVED, listener); }
});
