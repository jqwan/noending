import { api } from "../../api";
import { createReadResource } from "../../hooks/readResource";

// 概览跳过逐任务 Git 检查。不同投影的预读、刷新和快照必须各自独立。
export const taskCards = createReadResource(key => key === "overview"
  ? api.listWorkstreamCards("all") : api.listWorkstreamCards());
