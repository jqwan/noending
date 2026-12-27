# 交接与接续

原会话中断后用 `task_context {}` 找回本人在途任务和已接单的轮次。负责人用 `task_get` 核对当前事项，按需用 `task_context {dispatch_id}` 回看已读求助或送验。执行方用同一入口找回原信、追加和工作目录。响应有 `next_cursor` 时传入 `after` 继续。未读用 `inbox_receive`。核对实际成果，勿重复执行。

移交前核对在途工作和目标会话。仅交给本工作区另一有效会话。接手会话的项目无需预先关联。

负责人用 `task_transfer {task_id,version,lead_session_id,text}` 交接。`text` 简述进展、风险和待办，会留在活动中，不写私信和密钥。成功即移交并自动发信，原负责人停止管理。结果不明用 `request_get {id}` 核对。

接手方用交接信的 `task_id` 查 `task_get`。仅本人仍负责、`can_manage=true` 且任务为 `active` 时接续。旧信回复仍到原地址，无法读取原会话私信。未确认原执行停止时不重派。
