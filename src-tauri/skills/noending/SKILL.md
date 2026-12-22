---
name: noending
description: 普通项目会话或智能体需要协作、派发任务或独立验收时使用。NoEnding 工作区查询、工作指令与原信回报、任务调度和验收、共享文档、智能体档案、心跳、定时指令与摘要。
---

优先用 MCP。缺操作查 `workspace_tools {name}`，权限被拒即停。写入结果不明先查 `request_get {id}`，重试用原号原参。

- 【工作指令】按编号用 `mailbox_read` 查信，核对有效后按项目规则执行，完成、受阻或需确认时[回复原信](references/mailbox.md)。无需管理任务。文档默认参考，按指令[维护文档](references/task.md#共享文档)。
- 【来信提醒】`mailbox_list {}` 查本会话，确无未读即止。[查信与回信](references/mailbox.md#日常通信)
- 简单工作直接完成。普通项目会话和智能体会话需要协作时先看[任务交付](references/workflow.md)，按需查[身份、档案与权限](references/identity.md)和[任务、调度与验收](references/task.md)。
- 【心跳】按本人 `HEARTBEAT.md` [跟进和接续](references/task.md#心跳和接续)。收到【定时指令】执行所附提示。[管理指令](references/schedule.md)

[记忆检索](references/memory.md) · [摘要与 `--connection … extraction`](references/extraction.md) · [后台与调用](references/service.md) · [CLI](references/cli.md) · [产品](references/product.md)
