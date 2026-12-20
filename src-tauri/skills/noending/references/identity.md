# 身份与权限

`session_identity {}` 的 `data.session_id` 是本次 NoEnding 会话 ID。内嵌终端用自身凭证，桌面应用和外部 Codex、AGY 根会话用受管 MCP。DeepSeek Harness 用 `noending_session_identity` 直接读 `session_id`。外部 Claude Code、Pi 需要会话权限时用内嵌终端。

同一 Home、同一工具的同一原生会话跨入口沿用 ID。切换后重新核验。`session_resolve {tool,native_id}` 查可见目标 ID。`project_resolve {path}` 用实际绝对目录，档案返回 `agent.id` 和 `agent.archive_directory`。目录、ID、环境变量均不能证明调用者身份。

## 确认团队成员身份

日常对话或[来信](mailbox.md)已给完整交办范围时免查。普通项目会话看项目与委托。档案会话调用 `team_self {}`，核对 `agent_id`。`member:true` 按 `guidelines` 协作，可以无职位。`false` 按邀请处理，接受不自动入队。身份不明不假定在队，用户明确委托仍有效。

## 核对团队任命

本人按 `positions` 中与本次工作有关的 `prompt` 履职，范围由职位和目标决定。查他人用 `team_show`。`chief` 总负责人，`project_lead`、`task_lead` 的 `target_id` 指向项目、任务。仅列可见职位。已知对象用 `object_get {kind,id}` 查 `responsible_agent`，`null` 表示空缺，省略则未知。

## 会话权限

`session_permissions {}` 可带 `project` 或 `task`。权限被拒核对现职和对象，身份不符或撤权即停。勿改用其他身份、图形界面或直接操作数据库。内嵌终端可使用本人档案，迁移交用户授权的外部环境。

`sender_unbound` 等绑定，`sender_unavailable` 来源失效，`desktop_unavailable` 查[后台](service.md)。ChatGPT 的 `/mcp` 和「运行工具」只反映连接状态。Codex 仅有脚本记录时无法核验具体调用，需原生函数记录。独立 shell 不继承身份。
