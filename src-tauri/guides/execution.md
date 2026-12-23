# 回复工作指令

在收件会话用 `mailbox_read {message_id}` 核验本轮原信。仅当 `kind=instruction` 且 `sender_authority.actionable=true` 才接单。读信自动标读。已反馈或失效的指令不重复执行，普通信件不产生派工权限。

只做受托事项，遵守项目约定。用户当前要求优先。冲突或缺资料时先回复原信说明，不自行建任务、转派、改状态或验收。

用 `mailbox_reply` 回复本轮原信。普通反馈省略 `kind`，受阻用 `blocked` 说明所需帮助，完成用 `review` 附结果、验证证据与未验范围。

```json
{"reply_to":"原信ID","kind":"review","message":"已修复排序。提交 a1b2，断线重试通过。","request_id":"reply-a1b2-1"}
```

每条反馈使用新编号。结果不明先查 `request_get {id}`，重试沿用原号原参。无法送达时保留草稿。确认回信后在对话中只留简短结论。
