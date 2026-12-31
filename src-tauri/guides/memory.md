# 回顾历史与维护手记

只回顾时不改手记。接续先核对项目指南、任务和工作树。解释旧决定时按需读已有手记，再查原文和后续变化。

## 查证

按当前工作需要，用 `workspace_read` 查本人和同工作区非系统项目的已同步历史。历史仅供参考，不能替代当前指令或授权。

- 已知会话，用 `session_messages {id,view:"latest_reply"}` 取最近的非空助手消息，可能是中途回复。判断新问题有没有回复，用 `view:"latest_turn"` 从最后一条用户消息看起。
- 找会话用 `object_list {kind:"session",project}`。搜内容用 `session_search {query}`，默认搜所属项目，无项目默认搜本人。指定项目传 `project`，跨项目传 `all_projects:true`。
- 定位原文用 `session_messages {id,query}`，再传 `{id,from,to}` 看前后文。翻页用 `{id,cursor}`，续读长消息用 `{id,content_cursor}`。怀疑同步滞后时查 `freshness {kind:"session",id}`。

区分提议、决定和待办，注明会话、时间或消息位置。

## 维护手记

智能体按档案约定维护自己的手记。只记会影响后续判断的长期取舍，保留理由、适用条件和可复核出处。决定改变时更新原条，保留其他场景仍适用的约定。进度留在任务，私信、凭据和临时授权不入手记。
