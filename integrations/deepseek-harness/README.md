# DeepSeek Harness 桌面会话授权

macOS 上默认开启桌面会话授权。首次从 NoEnding 的「在桌面应用中继续」打开 DeepSeek Harness。可在「运行工具」详情页查看授权状态。已打开的应用可能需要重新加载插件。之后可以直接打开 DeepSeek Harness。

NoEnding 在桌面 profile 中安装 `session-bridge.mjs`，并在 `profiles/desktop/cordis.patch.yml` 登记插件。旁边的 `noending-connector.json` 只记录 NoEnding Home 和连接器路径。切换到同一 Home 的兼容正式版或开发版后，下次工具调用会找到当前桌面服务。

Cordis 插件从每次工具执行的上下文读取当前原生会话 ID。NoEnding 核验官方桌面应用、后台进程、连接器及其通信两端，再按当前会话的权限执行操作。查阅直接使用当前会话。发信只需提供收件人的 NoEnding 会话 ID 和正文。旧版曾关闭的桌面会话授权会自动启用，已单独撤权的会话仍会被拒绝。

连接器的操作入口指引只在 `noending_workspace_tools` 说明中显示一次。外层工具名带 `noending_` 前缀，指南名和内部操作名不变。

当前会话有新来信时，部分只读查询的结果会附带 `noending_mail_notice`。同一桌面进程内，该会话再次查询不会重复提示同一批来信。提示为 `📩`，请用 `noending_mailbox_receive` 和新的 `request_id` 查收。提示本身不含正文，查收后返回正文并标读。

| 工具 | 用法 |
| --- | --- |
| `noending_session_identity` | 查询当前会话的 NoEnding ID |
| `noending_mailbox_list` | 列出当前会话的信头 |
| `noending_mailbox_read` | 打开正文并自动标读 |
| `noending_mailbox_reply` | 使用原信 ID 回信 |
| `noending_mailbox_receive` | 批量查收信件并标读 |
| `noending_mailbox_send` | 向 NoEnding 会话发信 |
| `noending_request_get` | 查看本会话的写入回执 |
| `noending_workspace_tools` | 查询按需工具和参数 |
| `noending_workspace_read`、`noending_workspace_write` | 按返回的 `via` 选择读写入口。内部操作名如 `agent_get`、`task_list` 不加前缀 |
