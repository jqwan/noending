import { api } from "../../api";
import { createReadResource } from "../../hooks/readResource";

export const mailboxes = {
  all: createReadResource(id => api.mailboxList(id, "all")),
  ordinary: createReadResource(id => api.mailboxList(id, "ordinary")),
  task: createReadResource(id => api.mailboxList(id, "task")),
  system: createReadResource(id => api.mailboxList(id, "system")),
  unread: createReadResource(id => api.mailboxList(id, "unread")),
};
