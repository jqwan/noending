# 交接与接续

用 `task_list` 找回工作。`scope:"leading"` 返回本人负责的进行中任务及遗留异常，暂停或取消后先核实原执行是否停止。`scope:"assigned"` 查本人已接单未送验的轮次。缺工作信时用 `task_get {dispatch_id}` 回看本人已读反馈或指令、追加和工作目录。翻页将 `next_cursor` 传给 `after`。未读用 `inbox_receive`。先核对现场，勿重复执行。

修改已交付成果，先查 `task_list {mine:true,status:"completed",visibility:"normal",limit:5}`，未命中再按项目查。用 `task_get` 核对目标和负责人。本人负责时 `task_update {task_id,version,status:"active"}` 重开，原事项返工用 `item_update`，补充范围用 `item_create`。有开发目录再核对 `development`。合并与否不决定是否新建任务。

移交前核对在途工作和目标会话。仅交给本工作区另一有效会话。接手会话的项目无需预先关联。

负责人用 `task_transfer {task_id,version,lead_session_id,text}` 交接。`text` 简述进展、风险和待办，会留在活动中，不写私信和密钥。成功即移交并自动发信，原负责人停止管理。结果不明用 `request_get {id}` 核对。

接手方用交接信的 `task_id` 查 `task_get`。仅本人仍负责、`can_manage=true` 且任务为 `active` 时接续。旧信回复仍到原地址，无法读取原会话私信。未确认原执行停止时不重派。
