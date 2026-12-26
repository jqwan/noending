# 身份、档案与权限

`session_identity {}` 的 `data.session_id` 是本次会话 ID。内嵌用自身凭证。受管 MCP 支持桌面应用、外部 Codex 和 AGY 根会话，以及 macOS 有原生转录的外部 Claude Code 主会话。DeepSeek Harness 用 `noending_session_identity` 直接读 `session_id`。Pi 用内嵌终端。

同一 Home、同一工具的同一原生会话跨入口沿用 ID。切换后重新核验。`session_resolve {tool,native_id}` 查可见目标 ID。`project_resolve {path}` 用实际绝对目录。目录、ID、环境变量均不能证明调用者身份。

## 会话权限

`session_permissions {}` 可带 `project` 或 `task`。`can_lead` 表示可负责，`can_dispatch` 表示可调度。只有当前负责会话能管理和验收。`supports_instruction`、`supports_auto_assign`、`supports_mail_wake`、`supports_auto_start`、`supports_auto_resume` 分别对应接受指定、参与项目自动分配、来信唤醒、自动新建和自动续接的支持情况。实际投递还需核对运行状态和目录信任。

所有有效会话都能查看本工作区任务。历史限本人和所属项目，无项目时限本人。信箱仅限本人。普通项目和智能体项目适用同一规则，联机协作也一样。项目关联和派工不会开放其他项目的历史或他人的私信。

直接读写核心数据库、恢复快照或身份凭证须核实用户本次授权的对象和操作。派工转述不能替代原始授权，任务结束后授权失效。改库仍需备份、事务和校验。

身份不明、权限被拒或撤销时，停止相关操作。不得切换身份或借其他入口绕过核验。`sender_unbound` 等绑定，`sender_unavailable` 来源失效，`desktop_unavailable` 查后台（`guide=service`）。连接正常不代表身份有效。外部 Codex CLI 可核验直接调用，或通过宿主提供的 `itemId` 匹配当前轮次进行中的脚本调用。脚本文本不能证明身份。独立 shell 不继承身份。

## 项目与联系人

- 用 `session_identity {}` 核对本人的项目和智能体身份。分身共享档案，各有独立的会话 ID 和信箱。
- 用 `object_list {kind:"project",is_agent:true}` 查智能体项目，省略 `is_agent` 查两类项目。用 `object_get {kind:"project",id}` 查详情。
- 将项目 ID 传给 `object_list {kind:"session",project:"项目ID"}` 查联系人，选具体会话的 `id` 发信。联机发信用 `mailbox_peers` 返回的完整地址。

## 新建与续接

仅限本项目或本会话负责的进行中任务关联项目。按 `workspace_tools {name}` 核对参数和调用入口。

- `session_start {project_id,tool,message,target?}` 新建，也可用已登记的绝对目录 `cwd` 代替 `project_id`。首条消息至少含一个非空白字符，不能含 NUL。
- `session_resume {id,target?}` 续接，传 NoEnding 会话 ID。
- `target` 默认 `embedded`（内嵌终端）。支持终端启动的工具可选 `terminal`（系统终端）。`desktop`（桌面应用）仅用于支持桌面续接的会话。
- `session_start_status {id}` 传本会话原启动请求号查绑定。外部启动可能无法确认绑定。联系时只用已核实的会话 ID，不能用请求号或终端 ID 代替。派工见 `dispatch`。
