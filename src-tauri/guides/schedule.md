# 本会话指令

到期时 NoEnding 生成不可修改的定时信。用 `mailbox_receive {request_id}` 查收，核对系统信的 `body` 后执行。手动触发直接发送原文。用户委托管理 NoEnding 指令时才写入或触发。ChatGPT 自动化独立，勿两边重复创建。仅限当前核验会话的普通指令，无需会话 ID。`own_schedules` 不含其他会话和全局模板。

## 操作

查询用 `workspace_read`，创建、修改和控制用 `workspace_write`。`schedule_list {}` 定位，`schedule_get {id}` 取完整正文和最新字符串 `revision`。列表及写入响应省略正文。

- `schedule_create {name,description,frequency?}`，名称和投递正文均不能为空。
- `schedule_update {id,revision,definition:{name,description,frequency?}}` 完整替换，**省略频率会变为手动**。
- `schedule_control {id,revision,action}` 支持 `pause`、`resume`、`trigger`、`delete`。立即触发不改计划，可能更新版本。看 `result` 核对投递，执行结果另查。

## 时间

启用时须有未来触发点。`frequency` 示例用主机本地时间，时间戳为 Unix 秒。

- 单次 `{"kind":"once","at":1893456000}`
- 间隔 `{"kind":"interval","minutes":30}`，整数至少 1 分钟
- 每天 `{"kind":"daily","time":"08:00"}`
- 每周 `{"kind":"weekly","time":"08:00","weekdays":[1,3,5]}`，周一至周日为 1 到 7
- 自定义 `{"kind":"custom","start":1893456000,"rule":"FREQ=WEEKLY"}`，不支持秒级

创建、恢复、触发及修改手动或启用中的指令要求可内嵌续接。手动不能暂停或恢复。暂停改频率后仍需恢复，已结束先改未来时间。核对 `state` 和 `next_at`。
