# 找回记忆

普通项目会话查本项目。有效档案会话查本人档案和全部普通项目的历史与摘要，无需任职。其他智能体档案私有。所有已核验有效会话可查任务摘要。协作室和更新另验权限。

按问题选最小范围。用[实际目录和身份](identity.md)定位。需要归档时加 `scope:"all"`。未命中仅说明当前范围内未找到。

- 恢复背景用 `summary_get {kind,id}` 或 `summary_search {query,project?}`。项目筛选可能含跨项目任务，限会话传 `kind:"session"`。按事项读需 `item_id,revision`。
- 核对原话用 `session_search {query,project}` 搜项目，`session_messages {id,query}` 在会话内区分大小写。最近消息用 `{id,limit}`。
- 按命中的 `sequence` 用 `session_messages {id,from,to,limit}` 读上下文。编号从 1 开始含端点，指定范围从旧到新，默认续页查更早内容。长消息按 `next_content_cursor` 传 `content_cursor` 拼接，游标失效重新定位。

## 同步与提取

`freshness {kind,id}` 查目标，省略两项查本会话。`checked_at` 和 `outcome` 核对检查边界及结果，`refreshed_at` 为摘要提交时间。`pending_messages` 仅统计入库未覆盖消息，`null` 未知。有缺口先看原文，说明时间与后续修正。最新来源由用户在运行工具同步。受托保存时[提取摘要](extraction.md)。
