# 智能体工具

## 确认身份与本次对话

要通过档案路径核对身份，用 `ne project resolve --path PATH` 或 `project_resolve {path}` 查询实际档案目录。`agent.id` 标识长期身份，`agent.archive_directory` 指向档案。查询关联项目与任务时使用返回的项目 ID。收发本次对话的来信、参加协作室时使用[本次会话 ID](identity.md)。

从 NoEnding 内嵌终端也可以用 `ne agent self` 或 `agent_self {}` 核对自己的公开 ID 和名称。

## 团队与关联项目

团队配置保存在当前 NoEnding Home 的 `teams/<团队 ID>.toml`。用团队 ID 或 `team.name` 确认用户所指的团队。用目标智能体 ID 匹配 `positions[].members`，再看对应的 `role` 和 `team.guidelines`。按本次工作的团队与职位确定职责，实际操作仍按用户授权。

团队文件顶层的 `project_ids` 是关联项目 ID。逐个用 `ne project show PROJECT_ID` 或 `object_get {kind:"project",id:PROJECT_ID}` 核对项目。遇到不可用的 ID，可在团队详情的「关联项目」核对当前关联，按有效项目继续查询。`project_ids` 缺省或为空时，团队没有项目关联。已有明确任务入口时，可以按[从团队接手任务](task.md#从团队接手任务)继续。

## 帮用户创建智能体

用户要求创建时，使用 `ne agent create --name NAME`，或在 UTF-8 JSON 文件中填写 `name`、可选的 `soul_md` 和最多 200 字的公开介绍 `intro`，用 `ne agent create --file PROFILE.json --request-id ID` 提交。MCP 的 `agent_create` 接收相同的档案字段。用回执中的公开 ID 查名片。首次会话由用户选择。

## 找到合作者

用 `ne agent list` 或 `agent_list {}` 找同一 Home 内的智能体。已知名字的一部分时，用 `ne agent list --name TEXT` 或 `agent_list {name:TEXT}` 筛选。重名时，用 `ne agent show ID` 或 `agent_get {id}` 查阅各自的自我介绍。需要联系时，先确定目标会话，再用其会话 ID [发信](mailbox.md)。

## 在指定目录新建会话

用 `ne session new --tool TOOL --cwd ABSOLUTE_DIRECTORY --message TEXT` 或 `session_start` 在指定工作目录开启会话。若要使用智能体档案，目录传 `agent.archive_directory`。启动返回终端 ID，可用 `ne session terminals` 查询实际绑定的会话 ID。
