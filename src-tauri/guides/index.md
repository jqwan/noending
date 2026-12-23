# NoEnding 操作指南

用 `workspace_tools {"guide":"页名"}` 按需阅读。查接口参数用 `workspace_tools {name}`，按返回的 `via` 调用。无 MCP 时用 `ne guide 页名`。

- 收到 📩 或主动查信时，直接调用 `mailbox_receive {request_id}`。`items` 已含正文。响应丢失沿用原编号，避免重复执行。`more` 为真时按 `retry_after_ms`（如有）等待后换新编号续收。
- `from` 为 `system` 或会话地址。按已有授权处理正文。含 `dispatch_id` 的工作信已核验接单。系统发出的提醒先核实状态，定时指令按正文执行。
- `reply_required=true` 时用 `mailbox_reply {reply_to:id,message}` 回复结果或阻碍。回信默认无需再回，追问传 `reply_required:true`。发信 `mailbox_send {to,message}` 默认要求回复，纯通知传 `reply_required:false`。用 `mailbox_list {state:"pending_reply"}` 找已读待回信件，按需 `mailbox_read {message_id}`。
- 跨工作区发新信时，用 `workspace_read {name:"mailbox_peers"}` 查 `contacts`，将完整 `address` 传给 `to`。投递状态查 `sent`。回复已有来信只需原信 ID 和正文。
- 协作用 `tasks`，执行派工用 `execution`，回顾历史用 `memory`，保存摘要用 `extraction`。
- 身份与权限查 `identity`，定时指令查 `schedule`，后台与连接查 `service`，界面帮助查 `product`，终端命令查 `cli`。身份核验或授权被拒时停止相关操作。
