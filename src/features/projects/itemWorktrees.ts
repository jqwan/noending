import { invoke } from "@tauri-apps/api/core";

export interface ItemWorktree {
  root_id: string;
  path: string;
  branch: string;
  base_commit: string;
  item_id: string;
  session_id: string | null;
  active: boolean;
  reason: string | null;
}

export function listItemWorktrees(projectId: string): Promise<ItemWorktree[]> {
  return invoke<ItemWorktree[]>("list_item_worktrees", { projectId });
}

export function cleanupItemWorktree(projectId: string, rootId: string): Promise<void> {
  return invoke<void>("cleanup_item_worktree", { projectId, rootId });
}
