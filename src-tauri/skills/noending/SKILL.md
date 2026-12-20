---
name: noending
description: NoEnding 工作区查询、来信提醒与回信、智能体任命、需求澄清、团队调度、任务交付、心跳、定时指令、记忆与摘要。
---

按授权优先用 MCP，权限被拒即停。缺操作查 `workspace_tools {name}`。写入不明查 `request_get {id}`，原号原参重试。

- 完整交付或协作先看[任务交付](references/workflow.md)，关键取舍不明先澄清。咨询和小改动按需查。
- 【来信提醒】`mailbox_list {}` 无未读即止，有信[核验](references/mailbox.md)。
- 档案会话用 `team_self {}` 查[在队身份](references/identity.md)、任命与约定，全队 `team_show {}`。[团队与调度](references/team.md)
- `object_list {kind:"task",assigned:true}` 查职责内任务，指定项目改用 `project`。[任务简览与接手](references/task.md)按需查分工和下一步。
- 【心跳】按 `HEARTBEAT.md`。跨轮续办见[事项接手](references/task.md#事项接手) · [协作室](references/collaboration.md)
- 【定时指令】执行所附提示。[管理指令](references/schedule.md)

[回忆与个人经验](references/memory.md) · [摘要与 `--connection … extraction`](references/extraction.md) · [后台与调用](references/service.md) · [CLI](references/cli.md) · [产品](references/product.md)
