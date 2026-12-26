import { invoke } from "@tauri-apps/api/core";

export interface Change {
  path: string;
  old_path: string | null;
  index: string;
  worktree: string;
}

export interface GitStatus {
  branch: string;
  head: string;
  upstream: string | null;
  ahead: number;
  behind: number;
  branches: string[];
  changes: Change[];
  truncated: boolean;
}

export type GitDiff = { text: string; binary: boolean; truncated: boolean };
export type GitAction =
  | { action: "stage" | "unstage" | "discard"; path: string }
  | { action: "commit"; message: string }
  | { action: "switch" | "create"; branch: string }
  | { action: "pull" | "push" };

export const gitApi = {
  status: (projectId: string, rootId: string) =>
    invoke<GitStatus | null>("git_status", { projectId, rootId }),
  diff: (projectId: string, rootId: string, path: string, staged: boolean) =>
    invoke<GitDiff>("git_diff", { projectId, rootId, path, staged }),
  run: (projectId: string, rootId: string, input: GitAction & { head: string }) =>
    invoke<void>("git_action", { projectId, rootId, input }),
};
