# 本会话指令

仅管理用户委托范围内的本会话指令。需要稍后验证且没有现成通知时，先查 `task_get.follow_ups`，没有同类计划再安排单次跟进。写明要核对的结果和停止条件，不重复建提醒。

到期用信中任务引用查 `task_get`，核对现状、负责人和授权。已解决就结束，确需返工才重开。

## 操作

`schedule_list {}` 定位，`schedule_get {id}` 取完整正文和最新字符串 `revision`。列表及写入响应省略正文。

- `schedule_create {name,description,frequency?,task_id?}`，名称和投递正文均不能为空。
- `schedule_update {id,revision,definition}` 完整替换。需保留关联时带上 `task_id` 和频率。
- `schedule_control {id,revision,action}` 支持 `pause`、`resume`、`trigger`、`delete`。立即触发不改计划，可能更新版本。看 `result` 核对投递，执行结果另查。

关联限本人负责的进行中、已交付任务。暂停任务、交接、取消或归档会暂停计划。

## 时间

启用时须有未来触发点。`frequency` 示例用主机本地时间，时间戳为 Unix 秒。

- 单次 `{"kind":"once","at":1893456000}`
- 间隔 `{"kind":"interval","minutes":30}`，整数至少 1 分钟
- 每天 `{"kind":"daily","time":"08:00"}`
- 每周 `{"kind":"weekly","time":"08:00","weekdays":[1,3,5]}`，周一至周日为 1 到 7
- 自定义 `{"kind":"custom","start":1893456000,"rule":"FREQ=WEEKLY"}`，不支持秒级

创建、恢复、触发及修改手动或启用中的指令要求可内嵌续接。手动不能暂停或恢复。暂停改频率后仍需恢复，已结束先改未来时间。核对 `state` 和 `next_at`。
