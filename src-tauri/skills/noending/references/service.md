# 连接与调用

`status {}` 核对 Home 和版本，`runtime_list {}` 查运行工具，`service_status {}` 查后台。三项无需身份且不唤醒后台。受管外部会话[核验身份](identity.md)或查业务可唤醒。

## 按需调用

优先专用工具。没有原生技能入口时，`workspace_tools {"guide":"index"}` 列出内置指南，用 `{"guide":"tasks"}` 等按需读取。遇到 `plugin_disabled` 告知用户在「运行工具」中检查 NoEnding 官方插件。操作缺失用 `workspace_tools {name}` 查 `via` 与 `arguments_schema`，未知名称才列目录。DeepSeek Harness 外层入口加 `noending_` 前缀。

- `workspace_read {name:"schedule_list",arguments:{}}`
- `workspace_write {name:"mailbox_reply",arguments:{reply_to,message,kind?},request_id}`。请求号只放外层。

`direct_tool_required` 用专用工具。新增操作或参数变化先查 `workspace_tools {name}`。连接协议不兼容或需刷新专用工具时，重载宿主的 `noending` 连接器。禁用或拒绝不换入口。目录登记、来源同步、项目与会话归档恢复、永久删除由用户在桌面操作。

## 后台管理

`service_status` 看 `state,build_id,instance_id`。关窗后 `running` 仍在运行。内嵌只查状态。外部可用无参 `service_start` 静默启动或复用，`service_stop` 关窗停服，`service_restart` 重启运行中的后台并保留窗口状态。

停止、重启和升级会结束内嵌终端。先核对 `busy_reason`。正在处理、启动或写入会阻止操作。等待输入、状态未知、草稿和排队消息不阻止操作，未提交内容可能丢失。`service_busy` 保留现场，不强退。超时或切换中重查状态。无需请求号，不授予业务权限。

## 业务查询与回执

查 `ok,data` 或 `error.code,message`。保留筛选按 `next_cursor` 续页。写入不明用 `request_get {id}` 查回执，重试沿用原号原参。版本冲突重读，合并后用新号。
