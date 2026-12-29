# 执行派工

`inbox_receive` 中`type=assignment` 已接单，按 `body` 执行，不另建任务。送验前查收追加和答复，沿用原信的 `dispatch_id`。

信件带 `worktree` 时，按本轮 `worktree.path` 切换实际开发目录，核对 `branch` 和 `base_commit`。仅在该目录修改、测试和按授权提交。追加、答复及打回补做也遵守此范围。目录缺失或归属不符时用 `help`，勿回退到主目录。本机独立事项送验前只暂存本轮成果，勿夹带原有改动。共享目录由负责人统一暂存。送验说明分支与改动。

授权内自主处理。需求不清、方案待定或受阻时，用 `help` 说明问题和需负责人确认的事，继续其余工作。超出授权或风险未明时先停相关步骤。必要审批照常进行。

用 `workspace_write` 调 `task_report`。进度 `progress` 单行最多 500 字，仅保留最新值。求助和送验各限 64 KiB。送验简述结果、验证和未验项，按需附证据。

```json
{"name":"task_report","arguments":{"dispatch_id":"本轮ID","action":"submit","message":"已修复排序，重连测试通过。Windows 未测。"},"request_id":"report-1"}
```

新报告换号。求助或送验结果不明先用 `request_get {id}` 查回执，重试用原号原参。送验锁定本轮，补充说明用普通 `mailbox_send`，补做等负责人打回。
