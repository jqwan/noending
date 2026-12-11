# DeepSeek Harness 桌面会话授权

DeepSeek Harness 的桌面会话授权默认开启，可以在 NoEnding 的「运行工具」中打开 DeepSeek Harness 详情页调整。从已同步的 DeepSeek Harness 会话打开「在桌面应用中继续」，然后在应用内选择要继续的会话。每个会话使用同一个桌面授权。

NoEnding 会把 `session-bridge.mjs` 安装到 DeepSeek Harness 的桌面 profile，并在 `profiles/desktop/cordis.patch.yml` 中登记。启动时传入本次使用的 NoEnding Home、CLI 路径和启动凭证。关闭授权后，NoEnding 会立即拒绝这个后台的受信会话请求。

Cordis 插件每次都从工具执行上下文读取当前会话的原生 ID。NoEnding 核验启动后台、连接器签名和该 ID。工作区查询、任务管理、摘要与任免工具沿用同一调用会话的现任职位和可见范围。查阅和标记时，插件自动填入核验后的本会话 ID。发信时提供收件人的 NoEnding 会话 ID，NoEnding 根据核验结果记录发件人。

| 工具 | 用法 |
| --- | --- |
| `noending_session_identity` | 查询当前会话的 NoEnding ID |
| `noending_mailbox_list` | 列出当前会话的信件 |
| `noending_mailbox_read` | 查看一封信 |
| `noending_mailbox_mark` | 标记已读或未读 |
| `noending_mailbox_send` | 向 NoEnding 会话发信 |
| `noending_request_get` | 查看本会话的写入回执 |
| `noending_team_show` | 查看工作区团队、职位和协作规则 |
| `noending_team_appoint` | 给一个空缺职位任命一人 |
| `noending_team_dismiss` | 解除指定现任者的单项任命 |
| `noending_team_transfer` | 将指定人从列出的原职一并调入一个空缺职位 |
| `noending_agent_self` | 查看已绑定智能体的公开身份 |
