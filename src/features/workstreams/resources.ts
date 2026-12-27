import { api } from "../../api";
import { createReadResource } from "../../hooks/readResource";

// 两种投影的字段和开销不同，不能相互覆盖。
export const taskCards = createReadResource(() => api.listWorkstreamCards());
export const overviewTasks = createReadResource(() => api.listOverviewTasks());
