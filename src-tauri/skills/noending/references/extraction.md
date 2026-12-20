# 整理摘要

仅按用户或桌面委托的目标、模式提取。先[核实覆盖](memory.md)。保存需目标写权限，任务摘要只依据可访问的共享活动。

## 选择入口

- 自主提取用 `summary_context {kind,id,mode:"update"}` 查询材料，`summary_input {context_id,input,cursor:0,limit:8}` 阅读，加 `query` 辅助搜索。用 `summary_submit {context_id,session_id?,reply,results}` 提交。
- 桌面委托仅在最终提交附 `delegation` 和 `from_session`（本会话 NoEnding ID），子会话提交省略。无法完成也要在有效上下文报告失败。

## 后台专用连接

启动消息提供 `--connection PATH extraction` 时先读指定 `requirements.md`，只用给出的完整前缀和以下操作。

- `inputs` 查范围、模式和输入名。
- `read --input NAME --cursor 0 --limit 8` 分页。`search` 同参加 `--query TEXT` 仅定位。
- `submit --file FILE` 从 UTF-8 JSON 提交单个目标，核对 `data.status`。

## 阅读与保存

每个输入从 0 按 `next_cursor` 读到 `end=true`，按序拼接 `part` 至 `last_part=true`。截断就缩小页重读，搜索不能替代完整阅读。按消息时间和明确修正取舍。

- `session` 综合有效旧摘要及 `from_sequence` 至 `through_sequence` 的消息。
- `task` 汇总截至本次截止位置的任务活动，区分进展、投递、反馈和验收。只保留可公开的证据，不写私人信件。
- `project` 逐一读 `pending_sessions` 的 `input` 并立即提交。单项失败报告原因后继续其他会话。全部成功或正常跳过才读完 `project-ID.jsonl`，结合会话摘要、目录与任务单独提交汇总。
- 默认增量。明确要求重生成才用 `regenerate`。会话与任务重读完整历史。项目先补齐会话再重新汇总，旧项目摘要仅供核对 ID。

## 摘要提交协议

`{"reply":{"status":"completed"},"results":{"session-ID":{"summary":{"items":[{"title":"结论","description":"说明","details":[]}]}}}}`

每次仅一个目标，用 `session-ID`、`task-ID` 或 `project-ID`。仅项目中的子会话另传顶层 `session_id`。提交完整列表，会话最多 15 项，任务及项目各 10 项。标题非空单行，描述为字符串，细则为非空文字数组，可为空数组。延续、改名、重排沿用 `item_identities` 的 ID，合并或拆分保留一个延续 ID，新增省略 ID。

完整阅读后无更新用 `reply={"status":"skipped","reason":"no_summary_content"}`。失败用 `{"status":"failed","error":"阶段与简短原因"}`，勿附原文或凭据。两者均传 `results={}`。

`updated/skipped` 已保存覆盖位置，`no_change` 无需保存，`failed` 仍待处理。超时[查回执](service.md)。自主上下文绑定调用会话，有效 24 小时。过期、历史改写或范围、版本变化须重新查读。新增消息留待下次。报告已保存数量、剩余范围和汇总状态。
