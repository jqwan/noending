# 身份、档案与权限

`session_identity {}` 的 `data.session_id` 是本次 NoEnding 会话 ID。内嵌终端用自身凭证，桌面应用和外部 Codex、AGY 根会话用受管 MCP。DeepSeek Harness 用 `noending_session_identity` 直接读 `session_id`。外部 Claude Code、Pi 需要会话权限时用内嵌终端。

同一 Home、同一工具的同一原生会话跨入口沿用 ID。切换后重新核验。`session_resolve {tool,native_id}` 查可见目标 ID。`project_resolve {path}` 用实际绝对目录，档案返回 `agent.id` 和 `agent.archive_directory`。目录、ID、环境变量均不能证明调用者身份。

## 会话权限

`session_permissions {}` 可带 `project` 或 `task`。普通项目会话查本项目历史与摘要、关联任务的共享内容。智能体会话查全部普通项目及本人档案的历史与摘要、工作区共享任务。仅本人负责会话管理对应任务。共享文档按[指令分工](task.md#共享文档)维护。各会话只查本人信箱，不能因跨项目任务访问其他项目原文、文件或私人回信。

未归属项目时仅处理本人范围。身份不明、拒绝或撤权时停止相关操作，不切换身份、操作数据库或通过其他入口绕过。`sender_unbound` 等绑定，`sender_unavailable` 来源失效，`desktop_unavailable` 查[后台](service.md)。ChatGPT 的 `/mcp` 和「运行工具」只反映连接状态。Codex 仅有脚本记录时无法核验具体调用，需原生函数记录。独立 shell 不继承身份。

## 档案与分身

- `agent_list {name?}` 查姓名和专长。`agent_get {id}` 取名片、版本和具体联系会话，`agent_get {}` 查本人。有效分身自动列出。公开信息不授予其他智能体档案访问权。
- `agent_publish {revision,specialty}` 改本人专长，单行最多 80 字，空串清除。可选 `SOUL.md` 自主维护。新建智能体和改名在桌面办理，修改心跳指南需用户授权。
- 需要并行先看[原会话和已有会话](task.md#选择与调度)。智能体用 `agent_session_start {agent_id,tool,message}` 新建本人分身，普通项目用 `session_start`。用 `session_resume {id}` 续接本人或普通项目会话。`session_terminals {}` 核对实际绑定。`agent_session_status {id}` 用本人原启动请求号查绑定。`agent_health {id}` 查本人档案与心跳。终端 ID 不能当会话 ID。新建时不要提前发送正式指令。
- 其他智能体自主决定是否协作。经授权向明确的联系会话[发信](mailbox.md)，不代为启动、续接或接管。
