---
name: noending
description: NoEnding 工作区查询、身份与任命、来信提醒与回信、任务交接和进展、团队调度、心跳、定时指令、记忆和摘要。
---

遵守用户指令和持续授权。普通开发不自动建任务、发信或加入协作。用同一 Home 的 MCP 或[绑定 CLI](references/access.md)。业务逐次验权，拒绝或禁用即停。写入超时查回执，用原参数和请求号重试，版本冲突先重读。

## 常用操作

- 档案会话用 `team_self {}` 查本人是否在队、任命和协作约定。查全队或编辑前用 `team_show {}`。
- `【来信提醒】` 查 `mailbox_list {}`。无未读即止，有信按[收信与验权](references/mailbox.md#收到来信提醒)逐封处理。授权完整无需另查团队。
- 查本人任务用 `object_list {kind:"task",assigned:true}`，按 `next_cursor` 续页。列表只含 ID、标题和更新时间。按需查 `object_get {kind:"task",id}`、`task_items {task:id}`。未归档任务追加进展用 `task_item_note {task:id,item_id,text}`，无需版本或署名。
- 收到 `【定时指令】` 执行标签下的提示词。[管理本会话指令](references/product.md#本会话指令)与 ChatGPT 自动化分开。

## 按需阅读

- [身份、任命与权限](references/identity.md) · [智能体与任免](references/agent.md) · [【NoEnding · 团队调度】](references/agent.md#团队调度)
- `【心跳】` 按本人 `HEARTBEAT.md` [复查](references/task.md#心跳按职责复查) · [任务与 `personal/WORK.md`](references/task.md) · [协作室](references/collaboration.md)
- [产品帮助](references/product.md) · [后台](references/access.md#后台管理) · [找回记忆](references/memory.md) · [摘要与 `--connection … extraction`](references/extraction.md)
