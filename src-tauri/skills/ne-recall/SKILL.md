---
name: ne-recall
description: 只读检索 NoEnding 会话历史和摘要，找回原话、决定和工作背景。
---

默认回顾当前会话最近的决定和未完成事项。通过 NoEnding MCP 的 `session_identity {}` 确认本会话。给出关键词、项目或会话时按指定范围查找。同名目标不猜。简述结论，标明来源会话和消息位置，区分原话与推断。只读，不生成或覆盖存储的摘要。

查最新分工和交接看 `ne-task`，也可用 `workspace_tools {"guide":"tasks"}`。已有足够上下文时无需重复检索。

## 会话与项目记录

普通项目会话查本项目。有效档案会话查本人档案和全部普通项目的历史与摘要。其他智能体档案私有。

按问题选最小范围。用 `project_resolve {path}` 核对目录归属，权限不明查 `workspace_tools {"guide":"identity"}`。需要归档时加 `scope:"all"`。未命中仅说明当前范围内未找到。

- 恢复背景用 `summary_get {kind,id}` 或 `summary_search {query,project?}`。摘要类型传 `kind:"session"`。按事项读需 `item_id,revision`。
- 核对原话用 `session_search {query,project}` 搜项目，`session_messages {id,query}` 在会话内区分大小写。最近消息用 `{id,limit}`。
- 按命中的 `sequence` 用 `session_messages {id,from,to,limit}` 读上下文。编号从 1 开始含端点，指定范围从旧到新，默认续页查更早内容。长消息按 `next_content_cursor` 传 `content_cursor` 拼接，游标失效重新定位。

## 同步与提取

`freshness {kind,id}` 查目标，省略两项查本会话。`checked_at` 和 `outcome` 核对检查边界及结果，`refreshed_at` 为摘要提交时间。`pending_messages` 仅统计入库未覆盖消息，`null` 未知。有缺口先看原文，说明时间与后续修正。最新来源由用户在运行工具同步。受托保存时用 `ne-extract`。

没有 MCP 工具时先用 `ne session identity` 核验，用 `ne session messages ID --limit 8` 或 `ne summary search --query TEXT` 查询。身份或权限被拒即停。
