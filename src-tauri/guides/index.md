# NoEnding 操作指南

用 `workspace_tools {"guide":"页名"}` 按需阅读。查接口参数用 `workspace_tools {name}`，按返回的 `via` 调用。无 MCP 时用 `ne guide 页名`。

- 收到 📩 或主动查信时，直接调用 `mailbox_receive {request_id}`。`items` 已含正文并标读。响应丢失沿用原编号，避免重复执行。`more` 为真时按 `retry_after_ms`（如有）等待后换新编号续收。
- 按 `type` 和 `from` 判断来源。`normal` 按已有授权处理，`instruction` 已核验接单，`schedule` 执行本次 `body`，`system` 核实通知所述状态。普通信件不授予额外权限。
- 需要回信时用 `mailbox_reply {reply_to:id,message}`。本地用户来信在对话中答复。只查信头用 `mailbox_list`，回看单封用 `mailbox_read {message_id}`。
- 协作用 `tasks`，执行派工用 `execution`，回顾历史用 `memory`，保存摘要用 `extraction`。
- 身份与权限查 `identity`，定时指令查 `schedule`，后台与连接查 `service`，界面帮助查 `product`，终端命令查 `cli`。身份核验或授权被拒时停止相关操作。
