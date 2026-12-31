# 信件与引用

收到 📩 用 `inbox_receive {request_id}` 查收并标读，有效派工同时接单。逐封按 `type` 处理。`more=true` 时按返回的 `retry_after_ms` 等待（如有），换号续收。重试同一请求才复用原号和原参数。

- 只看普通信和系统通知的信头用 `mailbox_list`。`mailbox_read` 读取并标读。普通信按需用 `mailbox_reply {reply_to:id,message}` 回复。
- 工作信按角色查 `dispatch`、`execution` 或 `review`。异常未解决时说明原因和复查条件。

主动联系用 `mailbox_send {to,message,reply_required?,refs?}`。本机可附 `refs:[{type:"task"|"item"|"dispatch",id}]` 定位已有对象。引用不改变任务状态。跨端用 `mailbox_peers` 的完整地址，省略本机引用。
