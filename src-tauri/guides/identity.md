# 身份与权限

`session_identity {}` 查 `data.session_id`、项目和智能体身份。未绑定时等会话 ID，切换后重新核验。同一 Home 和工具内，原生会话跨入口沿用 ID。分身共享档案，ID 和信箱独立。

- 内嵌终端用自身凭证。Pi（各平台）和 Windows 版 Claude Code 需内嵌。
- 受管 MCP 支持桌面应用、外部 Codex 和 AGY 根会话、macOS 有原生转录的外部 Claude Code 主会话。外部 Codex CLI 可直接调用，脚本调用须凭宿主的 `itemId` 核对本轮在途调用。脚本文本、目录、ID 和环境变量均不能证明身份。
- DeepSeek Harness 用 `noending_session_identity` 直接读 `session_id`。

身份不明、被拒或撤权时停止相关操作，勿换入口绕过核验。`sender_unbound` 等绑定，`sender_unavailable` 来源失效，`desktop_unavailable` 查后台（见 `service`）。

## 判断权限

`session_permissions {}` 可传 `task` 查 `task.manage`，或传 `project` 查 `project.read_history` 和 `project.can_launch`，二选一。

- 有效会话可查本工作区任务，仅负责人能管理和验收。`can_lead` 表示可负责，`can_dispatch` 表示已有本人负责的进行中任务。
- `supports_instruction`、`supports_auto_assign`、`supports_mail_wake`、`supports_auto_start`、`supports_auto_resume` 依次表示支持指定执行、项目自动分配、来信唤醒、自动新建和自动续接。投递时仍核对运行状态、目录信任和草稿。
- 可按需查本人和同工作区非系统项目的历史（见 `memory`）。信箱限本人，终端队列限本人和所属项目。跨设备授权独立。
- 直接读写核心数据库、恢复快照或身份凭证前须核实用户本次明确授权的对象和操作。派工转述不足以授权，任务结束后授权失效。改库仍需备份、事务和校验。

## 查找与联系

用 `workspace_read` 调用。`project_resolve {path}` 传已存在的绝对目录。`session_resolve {tool,native_id}` 查可见会话 ID，含归档。

`object_list {kind:"project"}` 查两类项目，加 `is_agent:true` 查智能体。详情用 `object_get {kind:"project",id}`。用 `object_list {kind:"session",project:"项目ID"}` 查标题、模型和状态，选会话 `id` 查历史或发信。跨端用 `mailbox_peers` 的完整地址。

## 新建与续接

仅限本项目或本人负责的进行中任务关联的本地项目。用 `workspace_write` 调用，派工见 `dispatch`。

- `session_start {tool,message}` 默认用所属项目。可传 `project_id` 或已登记的绝对目录 `cwd`，同时指定须匹配。首条消息须含非空白字符且不含 NUL。
- `session_resume {id}` 传其他未归档会话的 NoEnding ID，原目录须有效。
- `target` 默认 `embedded`（内嵌），支持终端启动可选 `terminal`（系统终端）。`desktop` 仅用于支持桌面续接的会话。
- 用 `workspace_read` 调 `session_start_status {id}`，传本人原启动请求号查绑定。外部启动可能无法确认。请求号和终端 ID 不能代替会话 ID。
