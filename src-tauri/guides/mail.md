# 信件与引用

收到 📩 用 `inbox_receive {request_id}`，逐封按 `type` 和提示处理。已读不等于处理完，异常未解除时说明原因和复查条件。普通信看信头用 `mailbox_list`，读单封用 `mailbox_read`，回复用 `mailbox_reply {reply_to:id,message}`。

`mailbox_send {to,message,reply_required?,refs?}` 用于沟通。本机可附 `refs:[{type:"task"|"item"|"dispatch",id}]` 定位已有对象。派工、追加、求助、送验和验收由任务接口处理。

跨端使用 `mailbox_peers` 的完整地址，省略本机引用。重试使用原请求号和原参数。
