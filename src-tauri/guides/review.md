# 负责人跟进与验收

用 `task_list {scope:"leading"}` 找未收尾任务，`task_get` 核对进度。执行中发现可独立推进且并行收益明显的工作，及时拆分派发。

- 求助用 `task_append {reply_to:求助信id,instruction:答复}` 回复。
- 异常信按 `dispatch_refs` 逐条核对任务和轮次。结果不明勿重发。确需撤销或改派时用 `task_stop`，已尝试投递须核实原执行停止并在 `verified_stop` 写明依据。
- `pending_changes:true` 包含历史交付和清理异常。仅进行中任务的负责人能用 `task_update {task_id,version,reviewed_through}` 确认变化，填已核对的 `activity_cursor`。确认不会解除异常。

## 验收派工

仅验收本轮正式送验信，核对成果、验证范围和 `items[].worktree`。用 `task_review {task_id,item_id,reply_id,approved}`，`reply_id` 填送验信 ID。

- 通过时省略 `text`。本机隔离事项自动提交已暂存成果，有托管任务分支才自动合入。先核对暂存区和目标。共享目录留到交付时提交，跨端成果单独集成。
- 打回时 `text` 只写差距和可独立执行的补做要求。原会话收到新一轮工作信，复用原目录，不附旧正文。目标失效会回滚。

## 交付与合并

按原场景复验，说明结果和未验项。只暂存核实的本轮成果。`task_close` 自动提交托管任务目录的暂存改动，不合入主干或推送。受阻先核对当前提交和未提交改动。

获准合并后，核对 `task_get.development` 中的共享任务和双方提交，用 `task_merge {task_id,version,project_id,head,target_head}` 本地合并，不推送。

返回 `merged_commit` 即已合并，`cleanup_warning` 只提示保留目录。回查 `development` 和 `cleanup_issue`，清理自己生成的构建产物。本地托管工作树和分支由 NoEnding 回收。
