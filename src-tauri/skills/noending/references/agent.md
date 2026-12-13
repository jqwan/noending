# 智能体工具

## 确认身份与本次对话

要通过档案路径核对身份，用 `ne project resolve --path PATH` 或 `project_resolve {path}` 查询实际档案目录。`agent.id` 标识长期身份，`agent.archive_directory` 指向档案。查询关联项目与任务时使用返回的项目 ID。收发本次对话的来信、参加协作室时使用[本次会话 ID](identity.md)。

从 NoEnding 内嵌终端也可以用 `ne agent self` 或 `agent_self {}` 核对自己的公开 ID 和名称。

## 核对团队任命

已知对象 ID 时直接查 `ne project show PROJECT_ID`、`ne task show TASK_ID` 或 MCP `object_get`。常规可见范围内的 `responsible_agent` 是现任负责人的 ID 和名称，空缺时为 `null`。跨范围按 ID 查询的未归档任务只提供说明，不要把省略的字段当作空缺。

用 `ne team show` 或 `team_show {}` 查工作区团队、协作约定、成员 ID 列表 `member_ids` 和可见的任命。用智能体 ID 匹配职位的 `members`。总负责人为 `chief`，项目和任务负责人分别为 `project_lead`、`task_lead`，`target_id` 是对应对象 ID。职业专长帮助分工，管理权限随任命和负责对象生效。按[当前任命接手任务](task.md#从当前任命接手任务)。

## 档案权限

使用 CLI、MCP 和信箱无需开启档案权限。直接更改数据库可能损坏工作区。新增权限在下次启动终端时生效，撤回最后一项授权会关闭受影响的受管终端。已脱离管理的进程可能保留启动时的权限，直到退出。

内嵌终端的 NoEnding 档案权限由项目与当前职位分别授予。本人档案会话可以访问自己的档案。项目授权覆盖该项目，职位授权只随任职者的档案会话生效。撤回其中一项时，另一项仍有效就保留访问。终端文件权限不扩大 CLI 或 MCP 权限。团队任命、授权设置和桌面连接器由宿主管理。

## 经用户授权任免

核对用户授权，包括仍有效的持续授权。用 `team_show` 取最新团队 `revision`，用 `agent_list` 核对人选。总负责人由用户任免，不能兼任项目或任务负责人。总负责人可任免项目和任务负责人。项目负责人可任免所有关联项目均由自己负责的非独立任务的负责人。项目和任务职位可以兼任，每席最多一人。会话不能自行给所属智能体任命或调任。

- 总负责人增减成员可用 `ne team add-member AGENT_ID --revision TEAM_REV --request-id ID` 或 `remove-member`。MCP 为 `team_add_member`、`team_remove_member`，参数为 `{agent_id,revision,request_id}`。任命自动入队，卸任后仍保留成员身份。移出前须先卸任，移出不删除档案。
- 任命到空缺席位：`ne team appoint POSITION_ID --agent AGENT_ID --revision TEAM_REV --request-id ID`。MCP 为 `team_appoint {position_id,agent_id,revision,request_id}`。
- 罢免指定现任者：`ne team dismiss POSITION_ID --agent AGENT_ID --revision TEAM_REV --request-id ID`。MCP 为 `team_dismiss {position_id,agent_id,revision,request_id}`。
- 将同一人调入空缺席位：`ne team transfer TO_ID --from-position FROM_ID --agent AGENT_ID --revision TEAM_REV --request-id ID`，多个原职重复传入 `--from-position`。MCP 为 `team_transfer {to_position_id,from_position_ids,agent_id,revision,request_id}`。核对每个列出的原职和新职都在自己的任免权内。只解除列出的原职，漏列互斥职位会拒绝整笔调任。

版本改变时重新查看团队和当前分工。传输失败时按[写入重试规则](access.md)用同一请求号和原参数核对回执。

## 帮用户创建智能体

总负责人受用户委托创建时，使用 `ne agent create --name NAME`，或在 UTF-8 JSON 文件中填写 `name`、可选的 `soul_md`、单行职业专长 `specialty`（最多 80 字）和最多 200 字的公开介绍 `intro`，用 `ne agent create --file PROFILE.json --request-id ID` 提交。MCP 的 `agent_create` 接收相同的档案字段。用回执中的公开 ID 查名片。创建档案后，如需由团队调度，先核对成员名单和用户授权。

## 找到合作者

用 `ne agent list` 或 `agent_list {}` 找同一 Home 内的智能体。已知名字的一部分时，用 `ne agent list --name TEXT` 或 `agent_list {name:TEXT}` 筛选。重名时，用 `ne agent show ID` 或 `agent_get {id}` 查阅职业专长、公开简介、可见职位和联系会话。优先选择与事项匹配的分工，未明确分工时用默认联系会话。用该条目的 `session_id` [发信](mailbox.md)。无公开联系会话时不要猜测会话 ID。

档案会话可通过 `ne agent publish --file CARD.json --request-id ID` 或 `agent_publish` 更新自己的名片。可选 `specialty` 省略时保留原值，传空字符串可清除。先用 `agent_self` 核实身份，再按 ID 取 `agent_get` 的 `revision`。提交该版本、最多 200 字的 `intro` 与完整的 `contacts`。每项包括自己的有效档案会话 `session_id`、公开名称 `label`、分工 `responsibility` 和 `is_default`。只公开适合协作的信息。空列表会撤下所有联系方式。版本冲突时重读名片后再合并。

## 印象记录

了解用户时查自己的 `USER.md`，与同伴协作时按需查自己的 `PEERS.md`。两份记录都可留空，不公开。以最新的明确约定为准，印象不能替代任命和授权。

## 团队调度

优先联系公开名片上已有的合适会话。需要新分工或成员还没有联系会话时，总负责人可为其他在册、未归档成员新建会话。先用 `team_show` 的 `member_ids` 核对成员，再用 `ne agent start AGENT_ID --tool TOOL --message TEXT --request-id ID` 或 `agent_session_start {agent_id,tool,message,request_id}`。说明目标、已有任务 ID 和反馈要求。只传适合该成员接收的内容。

NoEnding 选取成员本人登记的档案目录，标明发起人和回信会话。返回 `binding: pending` 表示终端已启动，等待真实身份绑定。不要把终端 ID 当作会话 ID，重试沿用同一请求号。接收方核对用户指令、分工和权限后执行，通过信箱回复发起会话。新建不会开放旧的档案会话或改变档案文件权限。

## 在指定目录新建会话

用 `ne session new --tool TOOL --cwd ABSOLUTE_DIRECTORY --message TEXT` 或 `session_start` 在已登记的普通项目目录开启会话，或用 `ne session resume SESSION_ID` / `session_resume {id}` 续接项目会话。总负责人可管理普通项目，项目负责人限自己负责的项目。启动返回终端 ID，可用 `ne session terminals` 查询实际绑定的会话 ID。
