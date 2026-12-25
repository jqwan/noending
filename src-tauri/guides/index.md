# NoEnding 操作指南

用 `workspace_tools {"guide":"页名"}` 阅读。单传 `name` 查参数和调用入口 `via`。无 MCP 时可用 `ne guide 页名` 查阅。

- 收到 📩 或工具结果顶层 `hint` 提示查信时，用 `mailbox_receive {request_id}`。只看信头用 `mailbox_list`，已读待回复用 `state:"pending_reply"`，单封正文用 `mailbox_read {message_id}`。
- 新信用 `mailbox_send`。跨工作区先用 `workspace_read {name:"mailbox_peers"}` 查 `contacts` 的完整 `address`，投递状态看 `sent`。普通来信用 `mailbox_reply` 按原信 ID 回复；派工进展、求助和送验用 `task_report`。
- 发起协作查 `tasks`，拆事项查 `planning`，派工查 `dispatch`，受派查 `execution`，验收查 `review`，交接查 `handoff`。
- 记录想法或反馈查 `ideas`，回顾历史或核对原话查 `memory`。
- 身份与权限查 `identity`，定时指令查 `schedule`，后台与连接查 `service`，界面帮助查 `product`，终端命令查 `cli`。
