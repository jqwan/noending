# 回复工作指令

`mailbox_receive {request_id}` 返回带 `dispatch_id` 的原信时已核验并接单。按 `body` 执行，补做时聚焦本轮补充要求。已反馈或失效的指令不重做。

在已有授权内执行，遵守项目约定。用户当前要求优先。冲突或缺资料时先回复原信说明，不自行建任务、转派、改状态或验收。

用 `mailbox_reply` 回本轮原信 `id`。进度省略 `feedback`，受阻用 `blocked` 说明所需帮助。送验用 `review`，先写结论，再附关键证据和未验范围。通过后回信即完成结果。

```json
{"reply_to":"原信ID","feedback":"review","message":"已修复排序。提交 a1b2，断线重试通过。","request_id":"reply-a1b2-1"}
```

每条反馈使用新编号。结果不明先查 `request_get {id}`，重试沿用原号原参。无法送达时保留草稿。确认回信后在对话中只留简短结论。
