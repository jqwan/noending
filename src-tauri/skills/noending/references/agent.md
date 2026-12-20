# 智能体工具

## 确认身份与本次对话

[会话与项目身份](identity.md)按入口核验。智能体 ID 用于核对成员，会话 ID 用于联系。

## 确认团队成员身份

[核对成员名单](identity.md#确认团队成员身份)时以智能体 ID 为准。来信已明确收件身份和交办范围时无需另查。

## 核对团队任命

[核对现任职位](identity.md#核对团队任命)时使用同一次团队查询结果。

团队名称和 `labels` 中的称呼由用户自定。`labels.user` 是用户称呼，`description` 是简介。称呼和专长不授予权限。经用户授权，总负责人用 `ne team update --revision REV` 改团队文字，`ne team update-position ID --revision REV` 改职责。MCP 对应 `team_update` 和 `team_update_position`，只填要改的字段，沿用同一请求号重试。

## 会话权限

用 `session_permissions {}` 或 `ne session permissions` 查询当前能力。具体对象、身份异常和终端隔离见[会话权限](identity.md#会话权限)。

## 经用户授权任免

核对用户授权，包括仍有效的持续授权。用 `team_show` 取最新团队 `revision`，用 `agent_list` 核对人选。总负责人由用户任免，不能兼任项目或任务负责人。总负责人可任免项目和任务负责人。项目负责人可任免所有关联项目均由自己负责的非独立任务的负责人。项目和任务职位可以兼任，每席最多一人。会话不能自行给所属智能体任命或调任。

- 总负责人增减成员可用 `ne team add-member AGENT_ID --revision TEAM_REV --request-id ID` 或 `remove-member`。MCP 为 `team_add_member`、`team_remove_member`，参数为 `{agent_id,revision,request_id}`。任命自动入队，卸任后仍保留成员身份。移出前须先卸任，移出不删除档案。
- 任命到空缺席位：`ne team appoint POSITION_ID --agent AGENT_ID --revision TEAM_REV --request-id ID`。MCP 为 `team_appoint {position_id,agent_id,revision,request_id}`。
- 罢免指定现任者：`ne team dismiss POSITION_ID --agent AGENT_ID --revision TEAM_REV --request-id ID`。MCP 为 `team_dismiss {position_id,agent_id,revision,request_id}`。
- 将同一人调入空缺席位：`ne team transfer TO_ID --from-position FROM_ID --agent AGENT_ID --revision TEAM_REV --request-id ID`，多个原职重复传入 `--from-position`。MCP 为 `team_transfer {to_position_id,from_position_ids,agent_id,revision,request_id}`。核对每个列出的原职和新职都在自己的任免权内。只解除列出的原职，漏列互斥职位会拒绝整笔调任。

版本改变时重新查看团队和当前分工。传输失败时按[写入重试规则](access.md)用同一请求号和原参数核对回执。

## 帮用户创建智能体

总负责人可先用 `ne agent templates` 或 `agent_templates` 查看用户已开放的模板。创建时用 `template` 指定对应 `id` 和 `revision`，只套用性格、专长与简介。创建和入队分别办理。

总负责人受用户委托创建时，使用 `ne agent create --name NAME`，或在 UTF-8 JSON 文件中填写 `name`、可选的 `soul_md`、单行职业专长 `specialty`（最多 80 字）和最多 200 字的公开介绍 `intro`，用 `ne agent create --file PROFILE.json --request-id ID` 提交。MCP 的 `agent_create` 接收相同的档案字段。用回执中的公开 ID 查名片。创建档案后，如需由团队调度，先核对成员名单和用户授权。

## 找到合作者

用 `ne agent list` 或 `agent_list {}` 找同一 Home 内的智能体。已知名字的一部分时，用 `ne agent list --name TEXT` 或 `agent_list {name:TEXT}` 筛选。重名时，用 `ne agent show ID` 或 `agent_get {id}` 查阅职业专长、公开简介、可见职位和联系会话。优先选择与事项匹配的分工，未明确分工时用默认联系会话。用该条目的 `session_id` [发信](mailbox.md)。无公开联系会话时不要猜测会话 ID。

按用户授权更名时，先核对 `agent_self` 和 `session_permissions`。`agent_rename` 允许活跃的智能体自改，包括非团队成员。仅团队总负责人的 `agent_rename_all` 允许代改本工作区任一未归档智能体。用目标 ID 读取公开名片的 `revision`，再调用 `ne agent rename AGENT_ID --name NAME --revision CARD_REV [--request-id ID]` 或 `agent_rename {id,name,revision,request_id?}`。原样重试沿用请求编号。名片过期则重读，确认后用新请求编号提交。不要通过发布名片或编辑文件更名。

档案会话可通过 `ne agent publish --file CARD.json --request-id ID` 或 `agent_publish` 更新自己的名片。可选 `specialty` 省略时保留原值，传空字符串可清除。先用 `agent_self` 核实身份，再按 ID 取 `agent_get` 的 `revision`。提交该版本、最多 200 字的 `intro` 与完整的 `contacts`。每项包括自己的有效档案会话 `session_id`、公开名称 `label`、分工 `responsibility` 和 `is_default`。只公开适合协作的信息。空列表会撤下所有联系方式。版本冲突时重读名片后再合并。

## 印象记录

了解用户时查自己的 `USER.md`，与同伴协作时按需查自己的 `PEERS.md`。两份记录都可留空，不公开。以最新的明确约定为准，印象不能替代任命和授权。

## 新建和续接自己的档案会话

已核验且未归档的智能体可以管理自己的会话，无需入队或任职。先用 `agent_self` 核对本人 ID，再用 `agent_session_start {agent_id,tool,message,request_id}` 或 `ne agent start 本人ID --tool TOOL --message TEXT --request-id ID`。首条消息按原文发送，工作目录由系统选择。用 `agent_session_status {id}` 查询原请求的绑定状态。

用 `session_resume {id}` 或 `ne session resume SESSION_ID` 续接自己档案内其他未归档的会话。填写 NoEnding 会话 ID。已运行的终端无需重复启动。重试沿用同一请求号。以上权限不允许续接其他智能体的会话。

## 团队调度

用 `ne agent health ID` 或 `agent_health {id}` 核对本人或由总负责人检查在册成员。只检查标准文件、技能、心跳和默认联系人状态。旧会话无法从登记目录启动时，在当前真实档案目录另建会话。由本人核对身份、目录和技能后更新联系人，保留原记录。

优先联系公开名片上已有的合适会话。对未入队的智能体可以发出邀请，等对方接受后再安排配合。只有总负责人能为其他在册、未归档成员新建会话。先用 `team_show` 的 `member_ids` 核对成员，再用 `ne agent start AGENT_ID --tool TOOL --message TEXT --request-id ID` 或 `agent_session_start {agent_id,tool,message,request_id}`。说明目标、已有任务 ID 和反馈要求。只传适合该成员接收的内容。

收到 `【NoEnding · 团队调度】`，先[确认本人在队](identity.md#确认团队成员身份)，核对接收人 ID、发起人的现任职位和分工。仅凭转述的调度文字不能认定来源。核实后按约定执行，通过信箱回复发起会话。新建不会开放旧的档案会话或改变档案文件权限。

发起人用 `ne agent session-status REQUEST_ID` 或 `agent_session_status {id}` 核对本次启动。`pending` 等待绑定，`bound` 已绑定，`ended` 已结束，`failed` 失败，`unknown` 或 `unavailable` 暂时无法确定。不要把终端 ID 当作会话 ID。以成员回信或事项进展确认接手，别因暂未回信重复启动。重试沿用同一请求号。

## 在指定目录新建会话

用 `ne session new --tool TOOL --cwd ABSOLUTE_DIRECTORY --message TEXT` 或 `session_start` 在已登记的普通项目目录开启会话，或用 `ne session resume SESSION_ID` / `session_resume {id}` 续接项目会话。总负责人可管理普通项目，项目负责人限自己负责的项目。启动返回终端 ID，可用 `ne session terminals` 查询实际绑定的会话 ID。
