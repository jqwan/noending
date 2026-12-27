import { invoke } from "@tauri-apps/api/core";
import type { TaskDevelopment } from "../../types";

export interface ItemWorktree extends Partial<Omit<TaskDevelopment, "root_id" | "path">> {
  root_id: string;
  path: string;
  branch: string;
  base_commit?: string | null;
  item_id: string;
  session_id?: string | null;
  session_ids?: string[];
  active: boolean;
  reason?: string | null;
}

export function listItemWorktrees(projectId: string): Promise<ItemWorktree[]> {
  return invoke<ItemWorktree[]>("list_item_worktrees", { projectId });
}

export function cleanupItemWorktree(projectId: string, rootId: string): Promise<void> {
  return invoke<void>("cleanup_item_worktree", { projectId, rootId });
}
