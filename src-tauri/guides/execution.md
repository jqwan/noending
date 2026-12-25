# 执行派工

`mailbox_receive` 中仅顶层带 `dispatch_id` 的原信已核验接单。按本轮 `body` 直接执行，不重复请示、不另建任务。补做时聚焦本轮缺口。用户当前要求优先，超出范围、有冲突或缺资料时反馈负责人。

带 `supplement_to` 的追加工作信并入本轮，送验前查收，只回该字段指向的原信。

用 `mailbox_reply` 回复本轮原信。进度省略 `feedback`，受阻填 `blocked` 并说明所需帮助。送验填 `review`，附结论、证据和未验范围。

```json
{"reply_to":"原信ID","feedback":"review","message":"已修复排序。提交 a1b2，断线重试通过。","request_id":"reply-a1b2-1"}
```

按原信 ID 识别同轮重放，不重复执行或回信。新反馈用新编号，发送结果不明先用 `request_get {id}` 查回执，重试沿用原号原参。
