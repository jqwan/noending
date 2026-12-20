import { api } from "../../api";
import { createReadResource } from "../../hooks/readResource";

export const taskSummaryResource = createReadResource(id => api.getWorkstreamContextState(id));
