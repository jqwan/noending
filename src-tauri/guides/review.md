# 跟进与验收

`task_list {scope:"leading"}` 查本人负责的未收尾任务，`task_get` 核对现场与最新进度。查未核对变化用 `{mine:true,pending_changes:true}`，含历史交付。确认变化单独用 `task_update` 传 `reviewed_through=activity_cursor`。

- 执行过程中按需调整分工，发现可独立推进且并行收益明显的工作时，及时拆分派发。
- 答复求助用 `task_append {reply_to:求助信id,instruction:答复}`。只验收本轮正式送验信，核对成果与验证范围。
- 核对 `items[].worktree`。本机隔离事项通过时自动提交已暂存成果并合入托管任务分支，先核对暂存区和目标，打回复用原目录。跨端单独集成。
- `task_review {task_id,item_id,reply_id,approved}` 的 `reply_id` 填送验信 id。通过省略 `text`。打回只写差距和可独立执行的补做要求，原会话收到新一轮工作信，不附旧正文。目标失效会回滚。
- 异常信按 `dispatch_refs` 逐行核对任务和轮次。结果不明勿重发。确需撤销或改派时用 `task_stop`，已尝试投递须核实原执行停止并在 `verified_stop` 写明依据。

交付前重走原场景，核对改前改后结果，注明未验项。托管任务目录仅暂存核实的本轮成果，`task_close` 自动提交并交付。若受阻，先核对当前提交和未提交改动。获准后核对 `task_get.development`，用 `task_merge {task_id,version,project_id,head,target_head}` 本地合并。收到 `merged_commit` 即已合并，`cleanup_warning` 只提示保留目录。合入后回查 `task_get` 的 `development` 和 `cleanup_issue`。自己的构建产物自行清理，本地托管工作树与分支交给 NoEnding 回收。
