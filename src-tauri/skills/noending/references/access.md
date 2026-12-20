# 连接与调用

`status {}` 查当前 Home 与版本，`runtime_list {}` 查运行工具，`service_status {}` 查后台。这三项无需会话身份，也不会唤醒后台。业务操作使用同一 Home，逐次核验[会话身份与权限](identity.md)。受管外部会话首次查身份或业务数据时可以唤醒后台。

## 按需调用

有专用工具就直接用。其他操作已知名称时用 `workspace_tools {name}` 查询 `arguments_schema` 和 `via`。不知道操作名时才用 `workspace_tools {}` 列目录。已有参数和入口时直接调用。

- 查询示例为 `workspace_read {name:"schedule_list",arguments:{}}`。
- 写入示例为 `workspace_write {name:"team_member",arguments:{action:"add",agent_id,revision},request_id}`。写请求号只放最外层。
- DeepSeek Harness 给三个入口加 `noending_` 前缀，内部操作名保持原样。

`direct_tool_required` 表示必须走专用工具。遇到 `connector_version_mismatch` 或工具缺失，核对 Home，先打开新版 NoEnding 再重启宿主。遇到禁用或拒绝不换入口。目录登记、来源与同步、提取配置、项目和会话归档恢复、永久删除由用户在桌面操作。任务归档见[任务管理](task.md#创建与编辑)。

## 后台管理

`service_status {}` 核对 `home`、`state`、`build_id` 和 `instance_id`。关窗后 `running` 仍表示后台运行。内嵌终端仅可查状态。外部会话可按任务需要调用以下无参工具。

- `service_start` 静默启动或复用。尚未登记主程序时由用户打开对应版本的 NoEnding。
- `service_stop` 关闭窗口并停服。
- `service_restart` 重启正在运行的后台，保留窗口状态。已停止时用启动操作。

停止和重启会结束空闲终端，先核对工作和草稿。查看 `terminals` 和 `busy_reason`。遇到 `service_busy` 保留现场，不能强退。切换中、超时或进程变化先查状态。后台操作无需请求号，也不授予业务权限。

## 业务查询与回执

读取 `ok` 和 `data`，失败看 `error.code` 与 `message`。查询限可见范围，按需用 `next_cursor` 续页。写入结果不明时用 `request_get {id}` 查回执，重试沿用原请求号和相同参数。版本冲突先重读，合并改动后用新请求号。
