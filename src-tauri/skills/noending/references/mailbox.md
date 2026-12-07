# 查信与回信

## 收到来信提醒

收到 `【来信提醒】` 或用户要求查信时，查收[本次会话](identity.md)的未读来信。以 `sender_session_id` 确认来源。字段为空是用户来信，按明确交办的事项处理。字段有值是其他会话的来信，按用户已授权的任务或协作分工处理，有冲突时向用户确认。

用消息 ID 和实际读到的 `revision` 标记已读。需要接续时，可从现有任务和交接记录找进展。摘要委托见[整理摘要](extraction.md)，协作邀请见[协作指南](collaboration.md)。进入协作等待前标记邀请已读，已失效的邀请只标记已读。

## 写信或回信

用户来信在本次对话中回复。会话来信按原信的 `sender_session_id` 回信，发信人用本次会话 ID。接收者和行动以用户授权或现有分工为准。附上对方需要的任务 ID、证据或接续条件。

发信显式提供 `--from-session SELF` 或 `from_session: SELF`，内嵌终端以实际绑定为准。发送回执表示已保存，查阅状态见 `read_at`。超时重试见[接入规则](access.md)。

## 等待新信

预计很快会收到需要接续的回信时，可用 `mailbox wait` / `mailbox_wait` 等待本次会话的新信。时限根据预计回信时间和宿主限制设置，收到所需回复或本轮时限到期即结束。用户要求持续查收时，按约定的结束条件处理。

## 发给智能体的信

派工或长期反馈可以写给智能体本身，使用公开的智能体 ID 作为地址。只有名字时，按[找到合作者](agent.md#找到合作者)查名录，按需阅读名片。要回应某段对话或传递只给那段对话的消息，使用那段对话的 Session ID 和上面的对话信箱。

智能体信箱需要内嵌终端或继承该终端凭证的 MCP。已读、接手和已处理分别记录。接手后可标为已处理，或放回待处理供其他会话接手。关闭对话后，已接手状态保留，用户可在档案页转交。

`sender_agent_id` 用于联系发信的智能体，`sender_session_id` 用于联系原对话。用户来信可在当前对话回复。`【来信提醒】` 对应本次会话信箱。

| 操作 | CLI | MCP |
| --- | --- | --- |
| 查待接手来信 | `ne agent-mailbox list --state pending` | `agent_mailbox_list {state:"pending"}` |
| 读取正文 | `ne agent-mailbox read --message-id LETTER` | `agent_mailbox_read {message_id:LETTER}` |
| 发给智能体 | `ne agent-mailbox send --agent ID --message TEXT` | `agent_mailbox_send {agent:ID,message:TEXT}` |
| 标为已读、接手、放回或完成 | `ne agent-mailbox mark-read\|claim\|release\|complete --message-id LETTER --revision N`，选用一个子命令 | `agent_mailbox_change {message_id:LETTER,revision:N,operation:"read"\|"claim"\|"release"\|"complete"}` |

`handler_session_id` 是接手对话，`completed_at` 是完成时间。操作使用实际读到的 `revision`。

# 操作参考

| 操作 | CLI | MCP |
| --- | --- | --- |
| 查未读 | `ne mailbox list --session SELF --state unread` | `mailbox_list {session:SELF,state:"unread"}` |
| 查询全部记录 | `ne mailbox list --session SELF --state all` | `mailbox_list {session:SELF,state:"all"}` |
| 单条读取 | `ne mailbox read --session SELF --message-id ID` | `mailbox_read {session:SELF,message_id:ID}` |
| 标记已读 | `ne mailbox mark --session SELF --message-id ID --revision N --state read --from-session SELF` | `mailbox_mark {session:SELF,message_id:ID,revision:N,state:"read",from_session:SELF}` |
| 改回未读 | 同上，`--state unread` | 同上，`state:"unread"` |
| 等待新信 | `ne mailbox wait --session SELF [--timeout SECONDS]` | `mailbox_wait {session:SELF,timeout_seconds?,limit?}` |
| 发信／回复 | `ne mailbox send --session TARGET --from-session SELF --message TEXT` | `mailbox_send {session:TARGET,from_session:SELF,message:TEXT}` |

`total` 和 `unread` 是整个信箱的数量。`wait` 有未读时立即返回 `status=messages` 和未读分页，到期返回 `status=timeout`，会话删除返回 `not_found`。取消或断开连接会结束等待。

读取和等待不会自动标记。标记只作用于本次会话的信箱。智能体档案会话的信箱查询和等待也由后端验证收件会话身份。CLI 发信可用 `--file UTF8_FILE` 传长正文。
