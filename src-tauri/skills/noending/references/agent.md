# 智能体工具

## 确认身份与本次对话

要通过档案路径核对身份，用 `ne project resolve --path PATH` 或 `project_resolve {path}` 查询实际档案目录。`agent.id` 标识长期身份，`agent.archive_directory` 指向档案。查询关联项目与任务时使用返回的项目 ID。收发本次对话的来信、参加协作室时使用[本次会话 ID](identity.md)。

从 NoEnding 内嵌终端也可以用 `ne agent self` 或 `agent_self {}` 核对自己的公开 ID 和名称。

## 核对团队任命

已知 ID 时，直接用 `ne project show PROJECT_ID`、`ne task show TASK_ID` 或 MCP 的 `object_get` 查详情。读取 `responsible_agent` 可取得现任负责人的 `id` 和 `name`。普通项目或任务席位空缺时返回 `null`，无权查看对象时返回权限错误。

用 `ne team show` 或 `team_show {}` 查当前工作区团队及可见席位。核对团队协作约定，用智能体 ID 匹配职位的 `members`，再读职位职责。`pending_members` 保存迁移中待确认的人选，只有 `members` 中的现任者持有权限。按 `kind` 识别总负责人（`chief`）、总务处职位（`office`）、专项组职位（`specialist`）、项目负责人（`project_lead`）和任务负责人（`task_lead`）。自定义职位可改名。项目和任务席位的 `target_id` 分别是项目 ID 和任务 ID。按[当前任命接手任务](task.md#从当前任命接手任务)。

在受隔离的内嵌终端里，本人的档案项目目录可读写。总负责人和总务处可读写全部普通项目目录；项目负责人限本人负责的项目；任务负责人限所负责任务关联的普通项目。单独担任专项组职位时，通过 NoEnding 接口查阅普通项目资料。用户直接开启系统项目会话，职位不会授予系统项目或其他智能体私有档案的文件权限。

## 经用户授权任免

先核对用户明确授权的工作范围，包括仍有效的持续授权。缺乏授权时可提议人选。用 `team_show` 核对现任、空缺及团队 `revision`，用 `agent_list` 确认智能体 ID。总负责人可任免其他层级，总务处可任免项目和任务负责人，项目负责人可任免有项目且全部关联项目均由自己负责的任务负责人。总负责人由用户任免。每个席位限一人，同一人可兼任多个同层职位及专项组职位，总负责人不再占总务处席位。

- 任命到空缺席位：`ne team appoint POSITION_ID --agent AGENT_ID --revision TEAM_REV --request-id ID`。MCP 为 `team_appoint {position_id,agent_id,revision,request_id}`。
- 罢免指定现任者：`ne team dismiss POSITION_ID --agent AGENT_ID --revision TEAM_REV --request-id ID`。MCP 为 `team_dismiss {position_id,agent_id,revision,request_id}`。
- 将同一人调入空缺席位：`ne team transfer TO_ID --from-position FROM_ID --agent AGENT_ID --revision TEAM_REV --request-id ID`，多个原职重复传入 `--from-position`。MCP 为 `team_transfer {to_position_id,from_position_ids,agent_id,revision,request_id}`。核对每个列出的原职和新职都在自己的任免权内。只解除列出的原职，漏列互斥职位会拒绝整笔调任。

版本改变时重新查看团队和当前分工。传输失败时按[写入重试规则](access.md)用同一请求号和原参数核对回执。

## 帮用户创建智能体

总负责人或总务处受用户委托创建时，使用 `ne agent create --name NAME`，或在 UTF-8 JSON 文件中填写 `name`、可选的 `soul_md` 和最多 200 字的公开介绍 `intro`，用 `ne agent create --file PROFILE.json --request-id ID` 提交。MCP 的 `agent_create` 接收相同的档案字段。用回执中的公开 ID 查名片。首次会话由用户选择。

## 找到合作者

用 `ne agent list` 或 `agent_list {}` 找同一 Home 内的智能体。已知名字的一部分时，用 `ne agent list --name TEXT` 或 `agent_list {name:TEXT}` 筛选。重名时，用 `ne agent show ID` 或 `agent_get {id}` 查阅各自的自我介绍。需要联系时，先确定目标会话，再用其会话 ID [发信](mailbox.md)。

## 在指定目录新建会话

用 `ne session new --tool TOOL --cwd ABSOLUTE_DIRECTORY --message TEXT` 或 `session_start` 在已登记的普通项目目录开启会话，或用 `ne session resume SESSION_ID` / `session_resume {id}` 续接项目会话。总负责人、总务处可管理普通项目，项目负责人限自己负责的项目。其他智能体的档案会话由用户启动。启动返回终端 ID，可用 `ne session terminals` 查询实际绑定的会话 ID。
