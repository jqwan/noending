# 连接与调用

`status {}` 核对 Home 和版本，`runtime_list {}` 查运行工具，`service_status {}` 查后台。三项无需身份且不唤醒后台。受管外部会话核验身份（`guide=identity`）或查业务可唤醒。

## 按需调用

优先专用工具。`workspace_tools {"guide":"index"}` 列出内置指南，用 `{"guide":"tasks"}` 等按需读取。遇到 `plugin_disabled` 告知用户在「运行工具」中检查 NoEnding 官方插件。操作缺失用 `workspace_tools {name}` 查 `via` 与 `arguments_schema`，未知名称才列目录。DeepSeek Harness 外层入口加 `noending_` 前缀。

- `workspace_read {name:"schedule_list",arguments:{}}`
- `workspace_read {name:"agent_get",arguments:{id}}`
- `workspace_write {name:"task_update",arguments:{task_id,version,title},request_id}`。请求号只放外层。

`direct_tool_required` 用专用工具。新增操作或参数变化先查 `workspace_tools {name}`。连接协议不兼容或需刷新专用工具时，重载宿主的 `noending` 连接器。禁用或拒绝不换入口。目录登记、来源同步、项目与会话归档恢复、永久删除由用户在桌面操作。

## 后台管理

`service_status` 看 `state,build_id,instance_id`。关窗后 `running` 仍在运行。内嵌只查状态。外部可用无参 `service_start` 静默启动或复用，`service_stop` 关窗停服，`service_restart` 重启运行中的后台并保留窗口状态。

停止、重启和升级会结束内嵌终端。先核对 `busy_reason`。工作中的会话会中断并在下次启动时恢复。仅终端创建和正在写入消息会短暂阻止操作。等待输入、状态未知、草稿和排队消息不阻止操作，未提交内容可能丢失。`service_busy` 保留现场，不强退。超时或切换中重查状态。无需请求号，不授予业务权限。

## 业务查询与回执

查 `ok,data` 或 `error.code,message`。保留筛选按 `next_cursor` 续页。写入不明用 `request_get {id}` 查回执，重试沿用原号原参。版本冲突重读，合并后用新号。

## 升级与接续

开发库变更先按仓库存储规范用 `ne dev-schema` 在内存演练，编译后用 `prepare-dev-conversion.py --verify` 核对方案。保留终端环境，不访问正式库。

本机内嵌会话可通过 `workspace_write {name:"upgrade_install",arguments:{package:"绝对路径"},request_id}` 请求安装 NoEndingReleases 下的本机构建。收到 `staged` 后结束本轮，不能把交接当成安装成功。重启后用 `mailbox_receive {request_id}` 查收 `from=system` 的通知。恢复工作前先检查上轮执行结果。收到升级结果时，将正文中的预期构建和实际构建与 `service_status` 返回的 `build_id` 对照，核实原会话和互联，再向原委托方回复结果。失败或状态不明时勿重复安装。
