# 接续与交接

## 找回工作

用 `task_list` 查本会话的工作。以下两种范围只支持搭配 `after` 和 `limit` 翻页。

- `scope:"leading"` 查本人负责的未收尾任务。先核对现场，暂停或待合并的任务不自动恢复或合并。
- `scope:"assigned"` 查已接单未送验的轮次。用 `task_get {dispatch_id}` 回看本轮已读指令、追加、答复和工作目录，续页传 `after`。未读信另用 `inbox_receive`。

## 修改已有成果

先查 `task_list {mine:true,status:"completed",visibility:"normal",limit:5}`，未命中再按项目查。即使已合并，仍优先沿用原任务。

用 `task_get` 核对目标和负责人。负责人用 `task_update {task_id,version,status:"active"}` 重开已交付任务，重新核对 `development`。原事项返工时也需改为 `active`。

## 移交负责人

移交前核对在途工作。目标须为本工作区另一有效会话，其项目无需预先关联。

负责人用 `task_transfer {task_id,version,lead_session_id,text}` 移交。`text` 简述进展、风险和待办，会留在活动中，勿写私信或密钥。成功后自动发信，原负责人停止管理。结果不明用 `request_get {id}` 核对。

接手方用交接信的 `task_id` 查 `task_get`。仅本人仍负责、`can_manage=true` 且任务为 `active` 时接续。旧信回复仍到原地址，无法读取原会话私信。未确认原执行停止时不重派。
