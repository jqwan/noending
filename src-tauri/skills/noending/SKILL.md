---
name: noending
description: NoEnding 工作区查询、身份与任命、来信提醒与回信、任务交接和进展、团队调度、心跳、定时指令、记忆和摘要。
---

不擅自建任务、发信或加入协作。优先用 MCP。其余操作用 `workspace_tools {name}` 查[读写入口](references/access.md#按需调用)。无 MCP 或写脚本见 [CLI](references/cli.md)。权限被拒或工具禁用时停止。

- `【来信提醒】` 用 `mailbox_list {}` 查未读信头。无信即止，有信[逐封核验](references/mailbox.md)。授权完整无需另查团队。
- 档案会话用 `team_self {}` 查在队状态、本人任命与约定。查全队用 `team_show {}`。
- `object_list {kind:"task",assigned:true}` 查职责内任务，按需续页。详情用 `object_get {kind:"task",id}`，事项用 `task_items {task:id}`，追加进展用 `task_item_note {task:id,item_id,text}`。
- 写入超时用 `request_get {id}` 查回执，重试沿用请求号和原参数。版本冲突先重读。
- `【定时指令】` 执行随附提示。[管理本会话指令](references/product.md#本会话指令)。

## 参考

- [身份与权限](references/identity.md) · [智能体、任免与【NoEnding · 团队调度】](references/agent.md)
- `【心跳】` 按 `HEARTBEAT.md` 复查 · [任务与 `personal/WORK.md`](references/task.md) · [协作室](references/collaboration.md)
- [产品帮助](references/product.md) · [后台](references/access.md#后台管理) · [找回记忆](references/memory.md) · [摘要与 `--connection … extraction`](references/extraction.md)
