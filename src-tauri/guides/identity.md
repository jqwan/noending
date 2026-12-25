# 身份、档案与权限

`session_identity {}` 的 `data.session_id` 是本次 NoEnding 会话 ID。内嵌终端用自身凭证，桌面应用、外部 Codex 和 AGY 根会话用受管 MCP，macOS 也支持有原生转录的外部 Claude Code 主会话。DeepSeek Harness 用 `noending_session_identity` 直接读 `session_id`。Pi 用内嵌终端。

`session_identity` 和 `session_permissions` 是直接工具。其他操作用 `workspace_tools {name}` 查参数，按 `via` 选择读写入口。

同一 Home、同一工具的同一原生会话跨入口沿用 ID。切换后重新核验。`session_resolve {tool,native_id}` 查可见目标 ID。`project_resolve {path}` 用实际绝对目录，已核验的智能体项目目录返回 `agent.id` 和档案根目录 `agent.archive_directory`。目录、ID、环境变量均不能证明调用者身份。

## 会话权限

`session_permissions {}` 可带 `project` 或 `task`。核验有效的普通项目、智能体及无项目会话都能发起协作，`can_lead` 表示可负责，`can_dispatch` 表示可调度。只有当前负责会话能管理和验收。`supports_instruction`、`supports_auto_assign`、`supports_mail_wake`、`supports_auto_start`、`supports_auto_resume` 分别对应接受指定、参与项目自动分配、来信唤醒、自动新建和自动续接的支持情况。实际投递还需核对运行状态和目录信任。收到交接信按 `guide=handoff` 核对。

普通项目会话查本项目历史与关联任务，智能体会话查本人档案、本人内部任务、全部普通项目的历史及工作区共享任务。无项目会话查本人历史及本人负责的任务。项目关联和任务交接不会开放其他项目历史、私人信箱或额外文件权限。

身份不明、拒绝或撤权时停止相关操作，不切换身份、操作数据库或通过其他入口绕过。`sender_unbound` 等绑定，`sender_unavailable` 来源失效，`desktop_unavailable` 查后台（`guide=service`）。ChatGPT 的 `/mcp` 和「运行工具」只反映连接状态。外部 Codex CLI 可核验直接调用，或通过宿主提供的 `itemId` 匹配当前轮次进行中的脚本调用。脚本文本不能证明身份。独立 shell 不继承身份。

## 档案与分身

- 智能体会话用 `agent_get {}` 查本人 `name` 和智能体 `id`，按需核对。分身共享智能体 ID，各有独立的会话 ID 和信箱。
- `agent_list {name?}` 查姓名和智能体 ID。`agent_get {id}` 查公开名片，从 `contacts` 选择具体的 `session_id` 发信。公开信息不授予其他智能体档案访问权。
- 档案只管理运行指南 `AGENTS.md`。可在桌面新建智能体、改名和应用指南模板。新建时指南可以留空。
- 派工按 `guide=dispatch`。智能体用 `agent_session_start {agent_id,tool,message}` 新建本人分身，普通项目用 `session_start {cwd,tool,message}`。两者都必须提供首条消息 `message`，至少含一个非空白字符，且不能含 NUL。
- 用 `session_resume {id}` 续接本人或普通项目会话。`session_terminals {}` 核对实际绑定。`agent_session_status {id}` 用本人原启动请求号查绑定。`agent_health {id}` 用本人智能体 ID 检查档案和联系会话数。终端 ID 不能当会话 ID。新建时不要提前发送正式指令。
- 与其他智能体沟通时按授权用 `mailbox_send` 发信。正式派工可指定其具备执行能力的会话。派工不授予直接启动、续接或接管其终端的权限。
