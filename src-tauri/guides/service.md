# 连接与后台

`status {}` 查 Home 和版本，`runtime_list {}` 查运行工具，`service_status {}` 查后台的 `state`、`build_id`、`instance_id`。三项无需身份，不唤醒后台。关窗后 `running` 表示后台仍在。受管外部会话核验身份、查实时目录或调用业务时可唤醒后台。

## 调用与回执

专用工具直调。其他操作用 `workspace_tools {name}` 查 `via` 和 `arguments_schema`。DeepSeek Harness 只给外层工具名加 `noending_` 前缀。

- `workspace_read {name:"schedule_list",arguments:{}}`
- `workspace_write {name:"task_update",arguments:{task_id,version,title},request_id}`。请求号只放外层。

按 `ok` 查 `data` 或 `error.code`、`error.message`。保留筛选按 `next_cursor` 续页。写入不明用 `request_get {id}` 查回执，`interrupted` 先核对业务状态。重试沿用原号原参，版本冲突重读合并后用新号。

`direct_tool_required` 改用专用工具。`plugin_disabled` 在「运行工具」检查官方插件。协议不兼容或工具定义过时时重载宿主的 `noending` 连接器。禁用或拒绝时停止（见 `identity`）。目录登记、来源同步、项目与会话归档恢复、永久删除由用户在桌面操作。

## 后台管理

内嵌只可查后台状态。外部用 `service_start` 静默启动或复用、`service_stop` 关窗停服、`service_restart` 重启并保留窗口状态。均无参，无需请求号，不授予业务权限。超时或切换中重查状态。

停止、重启和升级会结束内嵌终端。先查 `busy_reason`。终端启动或写入消息会短暂阻止操作，遇 `service_busy` 勿强退。等待输入、状态未知、草稿和排队消息不阻止操作，未提交内容可能丢失。下次启动后，中断的工作先核实结果再接续，等待输入的继续等待。

## 受保护升级

开发库变更按仓库存储规范用 `ne dev-schema` 在内存演练，编译后用 `prepare-dev-conversion.py --verify` 核对方案。保留终端环境，不访问正式库。

仅本机已核验的有效会话（含外部终端和桌面应用）可用 MCP `workspace_write {name:"upgrade_install",arguments:{package:"构建目录绝对路径"},request_id}` 安装 `NoEndingReleases` 下的本机构建。

- `staged` 表示准备交接。按 `next` 操作，内嵌发起者结束本轮等待接续，外部发起者留在原宿主。
- 重启后原会话用 `inbox_receive {request_id}` 查系统信的 `upgrade.status`。`installed` 已安装，`rolled_back` 已回滚，`unverified` 待核实。比对 `current_build` 和 `service_status.build_id`，未达目标查 `target_build`。核实工作区及互联，勿重复安装。
