# 连接与调用

`status {}` 核对 Home 和版本，`runtime_list {}` 查运行工具，`service_status {}` 查后台。三项无需身份且不唤醒后台。受管外部会话核验身份（`guide=identity`）或查业务可唤醒。

## 按需调用

专用工具直接调用。查其他操作用 `workspace_tools {}`，传 `name` 查 `via` 和 `arguments_schema`，传 `guide` 读指南，两者互斥。DeepSeek Harness 只给外层工具名加 `noending_` 前缀。

- `workspace_read {name:"schedule_list",arguments:{}}`
- `workspace_read {name:"agent_get",arguments:{id}}`
- `workspace_write {name:"task_update",arguments:{task_id,version,title},request_id}`。请求号只放外层。

`direct_tool_required` 改用专用工具。`plugin_disabled` 在「运行工具」中检查官方插件。连接协议不兼容或需刷新专用工具时，重载宿主的 `noending` 连接器。禁用或拒绝不换入口。目录登记、来源同步、项目与会话归档恢复、永久删除由用户在桌面操作。

## 后台管理

`service_status` 看 `state,build_id,instance_id`。关窗后 `running` 仍在运行。这四个后台工具中，内嵌只可查状态；外部可用无参 `service_start` 静默启动或复用、`service_stop` 关窗停服、`service_restart` 重启后台并保留窗口状态。

停止、重启和升级会结束内嵌终端。先核对 `busy_reason`。工作中的会话会中断并在下次启动时恢复。仅终端创建和正在写入消息会短暂阻止操作。等待输入、状态未知、草稿和排队消息不阻止操作，未提交内容可能丢失。`service_busy` 保留现场，不强退。超时或切换中重查状态。四个后台工具均无需请求号，启动后台不授予业务权限。

## 业务查询与回执

查 `ok,data` 或 `error.code,message`。保留筛选按 `next_cursor` 续页。写入不明用 `request_get {id}` 查回执，重试沿用原号原参。版本冲突重读，合并后用新号。

## 升级与接续

开发库变更先按仓库存储规范用 `ne dev-schema` 在内存演练，编译后用 `prepare-dev-conversion.py --verify` 核对方案。保留终端环境，不访问正式库。

本机已核验的有效会话（含外部终端和桌面应用）用 MCP `workspace_write {name:"upgrade_install",arguments:{package:"绝对路径"},request_id}` 安装 NoEndingReleases 下的本机构建。

- `staged` 表示已交接。内嵌发起者结束本轮等待接续，外部发起者留在原宿主。
- 重启后先核对已有结果，接续未完成的工作。等待用户输入的会话恢复后继续等待。
- 升级发起会话用 `mailbox_receive` 查 `upgrade.status`。`installed` 表示已安装，`rolled_back` 表示已回滚，`unverified` 需核实。对照 `service_status.build_id` 和 `current_build` 检查工作区及互联。构建不符时另有 `target_build`。受派时用 `task_report` 回报本轮，结果不明勿重复安装。
