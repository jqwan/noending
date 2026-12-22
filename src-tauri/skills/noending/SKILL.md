---
name: noending
description: NoEnding 工作区接入、身份与权限、自动唤醒、定时指令、后台和产品帮助。
---

优先用 NoEnding MCP。操作缺失查 `workspace_tools {name}`。身份不明或权限被拒即停。写入结果不明先查 `request_get {id}`，重试用原号原参。

收到【唤醒】才调用 `workspace_write {name:"wake_pull",arguments:{},request_id}`。逐项处理，`more` 为真用新编号继续，有 `retry_after_ms` 先等待。普通信件和工作指令用 `mailbox_read {message_id}` 核实原信。工作指令、送验、受阻和交接按任务流程处理。定时事件按 `text` 执行。

按需加载一项技能。宿主未加载时用 `workspace_tools {"guide":"页名"}` 读取。

| 用途 | 技能 | 页名 |
| --- | --- | --- |
| 查信、回信 | ne-mail | mailbox |
| 分工、执行、验收 | ne-task | tasks |
| 只读工作简报 | ne-brief | brief |
| 查历史和摘要 | ne-recall | memory |
| 提取并保存会话摘要 | ne-extract | extraction |

[身份与权限](references/identity.md) · [定时指令](references/schedule.md) · [后台与调用](references/service.md) · [CLI](references/cli.md) · [产品](references/product.md)
