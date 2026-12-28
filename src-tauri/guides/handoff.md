# 交接与接续

原会话用 `task_list {mine:true}` 查负责的任务，或用 `task_list {scope:"assigned"}` 查已接单未送验的轮次。缺工作信时用 `task_get {dispatch_id}` 回看本人已读反馈或指令、追加和工作目录。翻页将 `next_cursor` 传给 `after`。未读用 `inbox_receive`。先核对现场，勿重复执行。

移交前核对在途工作和目标会话。仅交给本工作区另一有效会话。接手会话的项目无需预先关联。

负责人用 `task_transfer {task_id,version,lead_session_id,text}` 交接。`text` 简述进展、风险和待办，会留在活动中，不写私信和密钥。成功即移交并自动发信，原负责人停止管理。结果不明用 `request_get {id}` 核对。

接手方用交接信的 `task_id` 查 `task_get`。仅本人仍负责、`can_manage=true` 且任务为 `active` 时接续。旧信回复仍到原地址，无法读取原会话私信。未确认原执行停止时不重派。
