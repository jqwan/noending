import { api } from "../../api";
import { createReadResource } from "../../hooks/readResource";

// 本机跨项目的轻量投影，跳过逐任务 Git 检查，不能覆盖任务看板的完整快照。
export const overviewTasks = createReadResource(() => api.listWorkstreamCards("all"));
