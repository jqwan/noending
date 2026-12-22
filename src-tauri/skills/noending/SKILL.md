---
name: noending
description: 普通项目会话和智能体处理复杂工作时主动分工。NoEnding 工作区查询、工作指令与原信回报、任务调度与验收、共享文档、智能体档案、心跳、定时指令与摘要。
---

优先用 MCP。缺操作查 `workspace_tools {name}`，权限被拒即停。写入结果不明先查 `request_get {id}`，重试用原号原参。

- 收到【唤醒】用 `workspace_write` 调 `wake_pull`，`arguments:{}`，外层用新 `request_id`。逐项处理，`more` 为真用新编号继续，若有 `retry_after_ms` 先等待。
- `mail` 和 `instruction` 用 `mailbox_read {message_id}` [查原信](references/mailbox.md)。仅核实有效派工后执行并回复原信，交付以【送验】开头，受阻用【受阻】。
- `schedule` 按 `text` 执行，`heartbeat` 按本人 `HEARTBEAT.md` [检查](references/task.md#心跳和接续)。[管理指令](references/schedule.md)
- 简单工作自办，复杂工作按[任务交付](references/workflow.md)查重分工，默认传 `project_id`。派后先自办，按送验和异常通知跟进。按需查[身份与权限](references/identity.md)、[调度与验收](references/task.md)。

[记忆检索](references/memory.md) · [摘要与 `--connection … extraction`](references/extraction.md) · [后台与调用](references/service.md) · [CLI](references/cli.md) · [产品](references/product.md)
