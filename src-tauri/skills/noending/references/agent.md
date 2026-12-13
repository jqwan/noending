# 智能体工具

## 确认身份与本次对话

要通过档案路径核对身份，用 `ne project resolve --path PATH` 或 `project_resolve {path}` 查询实际档案目录。`agent.id` 标识长期身份，`agent.archive_directory` 指向档案。查询关联项目与任务时使用返回的项目 ID。收发本次对话的来信、参加协作室时使用[本次会话 ID](identity.md)。

从 NoEnding 内嵌终端也可以用 `ne agent self` 或 `agent_self {}` 核对自己的公开 ID 和名称。

## 核对团队任命

已知 ID 时，直接用 `ne project show PROJECT_ID`、`ne task show TASK_ID` 或 MCP 的 `object_get` 查详情。读取 `responsible_agent` 可取得现任负责人的 `id` 和 `name`。普通项目或任务席位空缺时返回 `null`，无权查看对象时返回权限错误。

用 `ne team show` 或 `team_show {}` 查当前工作区团队及可见席位。核对团队协作约定，用智能体 ID 匹配职位的 `members`，再读职位职责。权限以现任者为准。按 `kind` 识别总负责人（`chief`）、总务处职位（`office`）、专项组职位（`specialist`）、项目负责人（`project_lead`）和任务负责人（`task_lead`）。自定义职位可改名。项目和任务席位的 `target_id` 分别是项目 ID 和任务 ID。按[当前任命接手任务](task.md#从当前任命接手任务)。

## 档案权限

使用 CLI、MCP 和信箱无需开启档案权限。直接更改数据库可能损坏工作区。新增权限在下次启动终端时生效，撤回最后一项授权会关闭受影响的受管终端。已脱离管理的进程可能保留启动时的权限，直到退出。

内嵌终端的 NoEnding 档案权限由项目与当前职位分别授予。本人档案会话可以访问自己的档案。项目授权覆盖该项目，职位授权只随任职者的档案会话生效。撤回其中一项时，另一项仍有效就保留访问。终端文件权限不扩大 CLI 或 MCP 权限。团队任命、授权设置和桌面连接器由宿主管理。

## 经用户授权任免

先核对用户明确授权的工作范围，包括仍有效的持续授权。缺乏授权时可提议人选。用 `team_show` 核对现任、空缺及团队 `revision`，用 `agent_list` 确认智能体 ID。总负责人可任免其他层级，总务处可任免项目和任务负责人，项目负责人可任免有项目且全部关联项目均由自己负责的任务负责人。总负责人由用户任免。每个席位限一人，同一人可兼任多个同层职位及专项组职位，总负责人不再占总务处席位。

- 任命到空缺席位：`ne team appoint POSITION_ID --agent AGENT_ID --revision TEAM_REV --request-id ID`。MCP 为 `team_appoint {position_id,agent_id,revision,request_id}`。
- 罢免指定现任者：`ne team dismiss POSITION_ID --agent AGENT_ID --revision TEAM_REV --request-id ID`。MCP 为 `team_dismiss {position_id,agent_id,revision,request_id}`。
- 将同一人调入空缺席位：`ne team transfer TO_ID --from-position FROM_ID --agent AGENT_ID --revision TEAM_REV --request-id ID`，多个原职重复传入 `--from-position`。MCP 为 `team_transfer {to_position_id,from_position_ids,agent_id,revision,request_id}`。核对每个列出的原职和新职都在自己的任免权内。只解除列出的原职，漏列互斥职位会拒绝整笔调任。

版本改变时重新查看团队和当前分工。传输失败时按[写入重试规则](access.md)用同一请求号和原参数核对回执。

## 帮用户创建智能体

总负责人或总务处受用户委托创建时，使用 `ne agent create --name NAME`，或在 UTF-8 JSON 文件中填写 `name`、可选的 `soul_md` 和最多 200 字的公开介绍 `intro`，用 `ne agent create --file PROFILE.json --request-id ID` 提交。MCP 的 `agent_create` 接收相同的档案字段。用回执中的公开 ID 查名片。首次会话由用户选择。

## 找到合作者

用 `ne agent list` 或 `agent_list {}` 找同一 Home 内的智能体。已知名字的一部分时，用 `ne agent list --name TEXT` 或 `agent_list {name:TEXT}` 筛选。重名时，用 `ne agent show ID` 或 `agent_get {id}` 查阅公开简介、可见职位和联系会话。优先选择与事项匹配的分工，未明确分工时用默认联系会话。用该条目的 `session_id` [发信](mailbox.md)。无公开联系会话时不要猜测会话 ID。

档案会话可通过 `ne agent publish --file CARD.json --request-id ID` 或 `agent_publish` 更新自己的名片。先用 `agent_self` 核实身份，再按 ID 取 `agent_get` 的 `revision`。提交该版本、最多 200 字的 `intro` 与完整的 `contacts`。每项包括自己的有效档案会话 `session_id`、公开名称 `label`、分工 `responsibility` 和 `is_default`。只公开适合协作的信息。空列表会撤下所有联系方式。版本冲突时重读名片后再合并。

## 在指定目录新建会话

用 `ne session new --tool TOOL --cwd ABSOLUTE_DIRECTORY --message TEXT` 或 `session_start` 在已登记的普通项目目录开启会话，或用 `ne session resume SESSION_ID` / `session_resume {id}` 续接项目会话。总负责人、总务处可管理普通项目，项目负责人限自己负责的项目。其他智能体的档案会话由用户启动。启动返回终端 ID，可用 `ne session terminals` 查询实际绑定的会话 ID。
