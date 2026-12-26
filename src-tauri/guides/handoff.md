# 交接与接续

核对在途工作和目标会话。仅交给本工作区另一有效会话。普通会话的项目须已关联，内部任务仅限同一智能体。

负责人用 `task_transfer {task_id,version,lead_session_id,text}` 交接。`text` 简述进展、风险和待办，会留在活动中，不写私信和密钥。成功即移交并自动发信，原负责人停止管理。结果不明用 `request_get {id}` 核对。

接手方用交接信的 `task_id` 查 `task_get`。仅本人仍负责、`can_manage=true` 且任务为 `active` 时接续。旧信回复仍到原地址，无法读取原会话私信。未确认原执行停止时不重派。
