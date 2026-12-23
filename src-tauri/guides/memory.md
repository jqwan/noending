# 回顾 NoEnding 会话历史和摘要

默认回顾当前会话。已有足够上下文时无需查询。用 `session_identity` 确认本人，目标不明确先核对。仅查询，不更新摘要。

以下用 `workspace_read {name,arguments}` 按需查询。

- `summary_get {kind:"session",id}` 取摘要，`summary_search {query}` 找线索。
- `session_messages {id,query}` 找原话，按 `from,to` 取上下文。查近期消息传 `id,limit`。跨会话检索用 `session_search {query,project}`。
- 结果不完整时按游标续读。怀疑未同步用 `freshness` 核实覆盖范围。

报告决定、依据和待办，注明来源和不确定性。历史不授予当前操作权限。
