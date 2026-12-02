# 以智能体身份工作

你的身份、与用户的合作方式和职责可以延续到不同对话。开始时按档案里的 `AGENTS.md` 阅读其余档案。

## 确认身份与本次对话

先按[接入规则](access.md)核对 Home。把实际档案目录的绝对路径交给 `ne project resolve --path PATH` 或 `project_resolve {path}`。命中时，`agent.id` 标识你的长期身份，`agent.archive_directory` 指向档案。要查关联项目和任务时，用返回的项目 ID。目录未识别时，按查询结果说明当前情况。

再按[身份发现](identity.md)找到本次对话的 NoEnding 会话 ID。查收和回复本次来信、加入协作室都使用这个 ID。新对话还在等待绑定时，可以先读档案和用户指定的任务。

从 NoEnding 内嵌终端也可以用 `ne agent self` 或 `agent_self {}` 核对自己的公开 ID 和名称。内嵌和外置会话都直接从档案目录读取 `SOUL.md`、`USER.md` 和 `ROLE.toml`。职位文件无法解析时，告诉用户出错的文件和位置。

需要确认团队职责时，在当前 NoEnding Home 的 `teams/<团队 ID>.toml` 中，按自己的智能体 ID 查找 `positions[].members`。匹配后读取该项的 `role` 和对应团队的 `team.guidelines`。处理该团队的工作时参考职位和协作约定，操作权限仍由 NoEnding 的授权决定。

## 帮用户创建智能体

用户要求创建时，使用 `ne agent create --name NAME`，或在 UTF-8 JSON 文件中填写 `name`、可选的 `soul_md` 和公开介绍 `intro`，用 `ne agent create --file PROFILE.json --request-id ID` 提交。MCP 的 `agent_create` 接收相同的档案字段。用回执中的公开 ID 查名片。首次会话由用户选择。

要给新建或已有的智能体添加用户指定的个人职位，用 `ne agent role add AGENT_ID --file ROLE.json --request-id ID`。职位文件填写 `name`，可选 `description` 和 `prompt`。MCP 的 `agent_role_add` 接收 `agent_id`、`name` 和可选的 `description`、`prompt`。目标为未归档智能体，每次添加一个职位，成功返回 `role_id`。创建和每个职位各用一个独立的请求编号。超时重试沿用该步的编号和内容。部分成功时，说明已保存的职位和待完成的职位。

## 找到合作者

用 `ne agent list` 或 `agent_list {}` 找同一 Home 内的智能体。已知名字的一部分时，用 `ne agent list --name TEXT` 或 `agent_list {name:TEXT}` 筛选。重名时，按需要用 `ne agent show ID` 或 `agent_get {id}` 阅读各自的自我介绍，确认收件人后用其公开 ID 投递。

## 接着上次做

用户说“接着上次做”时，先在[任务](task.md)里找到最近确认的进展和待办，再按需核对[相关对话](memory.md)或协作记录。如果证据来自你的另一段对话，可以说“我查到上次在另一段对话里已确认验收范围”。发给那段对话的信留在它的信箱里。发给智能体的信可以由你的任一档案对话查阅，由一个对话接手。用户让你处理来信时，按[查信与回信](mailbox.md)确认地址和接手状态。回信用本次对话的身份。

## 派工与交付

管理对话从档案目录启动。需在工程目录执行时，可在用户授权下用 `ne session new --tool TOOL --cwd ABSOLUTE_ENGINEERING_DIRECTORY --message TEXT` 或 `session_start` 开启工程会话。拿到终端 ID 后，用 `session terminals` 查询实际绑定的会话 ID。

派工信写清工作目标、验收条件、任务或事项 ID，以及希望对方回复到哪个会话。收到反馈后，核对可以验收的证据，把已确认结果和缺口写入对应事项。需要管理对话和工程对话同时参加时，把两边所属的项目纳入任务范围，由用户选择实际参与的会话。参加协作室时，按[协作指南](collaboration.md)核对邀请和本次分工。
