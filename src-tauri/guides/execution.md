# 执行派工

`mailbox_receive` 中顶层带 `dispatch_id` 的原信已接单，按 `body` 执行，不另建任务。送验前查收 `supplement_to` 追加信，并入原轮，不单独回复。

授权内自主处理。需求不清、方案待定或受阻时，用 `help` 说明问题和需负责人确认的事，继续其余工作。超出授权或风险未明时先停相关步骤。必要审批照常进行。

用 `workspace_write` 调 `task_report`。进度 `progress` 单行最多 500 字，仅保留最新值。求助和送验各限 64 KiB。送验简述结果、验证和未验项，按需附证据。

```json
{"name":"task_report","arguments":{"dispatch_id":"本轮ID","action":"submit","message":"已修复排序，重连测试通过。Windows 未测。"},"request_id":"report-1"}
```

新报告换号。求助或送验结果不明先用 `request_get {id}` 查回执，重试用原号原参。送验锁定本轮，补充说明用普通 `mailbox_send`，补做等负责人打回。
