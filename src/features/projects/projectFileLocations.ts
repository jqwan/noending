import { api } from "../../api";
import type { ProjectDetailData } from "../../types";

export interface ProjectFileLocation {
  rootId: string;
  path: string[];
  line: number;
  column: number;
}

function unquote(value: string) {
  const quote = value[0];
  return (quote === '"' || quote === "'") && value.length >= 2 && value.endsWith(quote)
    ? value.slice(1, -1) : value;
}

/** Parse the position separately so a Windows drive letter or a space in a
 * quoted filename survives intact. The host resolves the path in its native
 * syntax and checks each candidate again when its preview is actually read. */
export async function resolveProjectFileLocation(
  project: Pick<ProjectDetailData, "project">, text: string, cwd?: string | null,
): Promise<ProjectFileLocation[]> {
  if (text.length > 32768) throw new Error("文件路径过长。");
  if (/[\u0000-\u001f\u007f]/u.test(text)) {
    throw new Error("文件位置只能包含一行路径。");
  }
  const value = unquote(text.trim());
  const suffix = /:(\d+)(?::(\d+))?$/.exec(value);
  const path = unquote(suffix ? value.slice(0, suffix.index) : value);
  if (!path || /^[a-z][\w+.-]*:\/\//i.test(path) ||
    /^(?:file|https?|mailto|javascript|data):/i.test(path)) {
    throw new Error("请输入项目内的文件路径，可在末尾加上行号和列号。");
  }
  const line = Number(suffix?.[1] ?? 1);
  const column = Number(suffix?.[2] ?? 1);
  if (![line, column].every(number => Number.isSafeInteger(number) && number >= 1)) {
    throw new Error("行号和列号需要是大于零的整数。");
  }
  const files = await api.locateProjectFile(project.project.id, path, cwd ?? null);
  return files.map(file => ({ ...file, line, column }));
}
