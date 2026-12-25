# 任务协作

先从本次请求和上文确认目标。如果只说要协作，没说要做什么，直接问用户，不必查任务列表。

- 仅查进度或讨论方案时只读。已知任务 ID 直接用 `task_get {task_id}`。只看自己负责的任务用 `task_list {mine:true}`。
- 收到已核验派工，按本轮原信执行，用 `task_report` 回报，不另建任务（`execution`）。

## 发起或接续

已核验的普通项目、智能体和无项目会话都能发起协作。

1. `task_list` 查重时不加 `mine`。用 `task_get` 核对目标和负责人。接续同一任务，其他会话负责时先协调或交接（`handoff`）。
2. 目标明确且无匹配，开工前用 `task_create` 一次创建任务和可验收事项（`planning`）。当前会话自动负责。智能体做共享工作时用 `project_ids` 指定本地普通项目，留空默认建本人内部任务。
3. 成为负责人后再查 `task_assign` 参数。先派独立工作，再做自办事项（`dispatch`）。小改动也可安排独立复核。核对投递，分工受阻时说明原因。
4. 按事项跟进临时进度、求助信和送验信。派工用 `task_review` 验收或退回，自办用 `item_update` 标记完成，整体验收后用 `task_close` 交付（`review`）。报告分工、成果和未验证项。

按需用 `workspace_tools {"guide":"页名"}` 查括号中的指南，单传 `name` 查参数。读写用 `workspace_read` 或 `workspace_write`，请求号放外层。
