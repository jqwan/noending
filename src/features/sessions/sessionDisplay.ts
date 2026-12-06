import { AGENT_TOOL_LABELS, type AgentTool } from "../../types";

/** 无标题 / title 未知的 Session：不拿 root_native_session_id 当标题糊用户。 */
export const UNTITLED_SESSION = "未命名会话";

/** 无 cwd 的 Session 仍然合法（Workstream 不是路径，Session 也不持有路径）。 */
export const NO_CWD = "未设置";

/** 后端新增未知 AgentTool 时的兜底，不留空白单元格。 */
const UNKNOWN_AGENT = "未知 AgentTool";

/** 有 cwd、但还没被 NoEnding 登记成 WorkspacePath 的 Project 单元格状态。 */
export const PROJECT_PENDING = "待解析";

/** 会话没有记录工作目录时的项目占位。 */
export const PROJECT_NO_PATH = "无工作目录";

export function agentDisplayLabel(agent: AgentTool | null | undefined): string {
  const key = (agent ?? "") as string;
  return (AGENT_TOOL_LABELS as Record<string, string>)[key] ?? UNKNOWN_AGENT;
}

/** title 由首条用户消息派生，可能为 null / 全空白。 */
export function sessionDisplayTitle(title: string | null | undefined): string {
  const t = (title ?? "").replace(/\s+/g, " ").trim();
  return t === "" ? UNTITLED_SESSION : t;
}

/** ISO → 本地可读时间；null / 非法值给出可读占位而不是 Invalid Date。 */
export function formatDateTime(iso: string | null | undefined): string {
  if (!iso) return "—";
  const t = new Date(iso);
  if (Number.isNaN(t.getTime())) return iso;
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${t.getFullYear()}/${pad(t.getMonth() + 1)}/${pad(t.getDate())} `
    + `${pad(t.getHours())}:${pad(t.getMinutes())}`;
}
