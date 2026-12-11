# 智能体工具

## 确认身份与本次对话

要通过档案路径核对身份，用 `ne project resolve --path PATH` 或 `project_resolve {path}` 查询实际档案目录。`agent.id` 标识长期身份，`agent.archive_directory` 指向档案。查询关联项目与任务时使用返回的项目 ID。收发本次对话的来信、参加协作室时使用[本次会话 ID](identity.md)。

从 NoEnding 内嵌终端也可以用 `ne agent self` 或 `agent_self {}` 核对自己的公开 ID 和名称。

## 核对团队任命

用 `ne team show` 或 `team_show {}` 查当前工作区团队。核对团队协作约定，用智能体 ID 匹配职位的 `members`，再读职位职责。按 `kind` 识别总负责人（`chief`）、总务处职位（`office`）、专项组职位（`specialist`）、项目负责人（`project_lead`）和任务负责人（`task_lead`）。自定义职位可改名。项目和任务席位的 `target_id` 分别是项目 ID 和任务 ID。按[当前任命接手任务](task.md#从当前任命接手任务)。

## 接受任命委托

用户可将一个职位的一次任命委托给指定会话。用 `ne team delegations` 或 `team_delegations {}` 查本会话可代任命的职位，核对职位 ID 和用户要求，从返回的 `eligible_agents` 确认候选智能体。对固定职位提交一人或明确留空；自定义职位按用户授权提交完整名单。

- 任命用 `ne team appoint POSITION_ID --member AGENT_ID --request-id ID`。多个成员重复传入 `--member`。
- 留空用 `ne team appoint POSITION_ID --clear --request-id ID`。
- 使用 MCP 时调用 `team_appoint {position_id:POSITION_ID,members:[AGENT_ID],request_id:ID}`。清空时传 `members:[]`。成功后本次委托结束；响应不确定时按[写入重试规则](access.md)核对回执。

## 帮用户创建智能体

用户要求创建时，使用 `ne agent create --name NAME`，或在 UTF-8 JSON 文件中填写 `name`、可选的 `soul_md` 和最多 200 字的公开介绍 `intro`，用 `ne agent create --file PROFILE.json --request-id ID` 提交。MCP 的 `agent_create` 接收相同的档案字段。用回执中的公开 ID 查名片。首次会话由用户选择。

## 找到合作者

用 `ne agent list` 或 `agent_list {}` 找同一 Home 内的智能体。已知名字的一部分时，用 `ne agent list --name TEXT` 或 `agent_list {name:TEXT}` 筛选。重名时，用 `ne agent show ID` 或 `agent_get {id}` 查阅各自的自我介绍。需要联系时，先确定目标会话，再用其会话 ID [发信](mailbox.md)。

## 在指定目录新建会话

用 `ne session new --tool TOOL --cwd ABSOLUTE_DIRECTORY --message TEXT` 或 `session_start` 在指定工作目录开启会话。若要使用智能体档案，目录传 `agent.archive_directory`。启动返回终端 ID，可用 `ne session terminals` 查询实际绑定的会话 ID。
