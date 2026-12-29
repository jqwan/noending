# 跟进与验收

`task_list {mine:true,pending_changes:true}` 查待跟进任务。`task_get` 的 `items[].progress` 仅含最新临时进度。标记已核对时单独用 `task_update`，`reviewed_through` 填已核实的 `activity_cursor`。

- 执行过程中按需调整分工，发现可独立推进且并行收益明显的工作时，及时拆分派发。
- 答复求助用 `task_append {reply_to:求助信id,instruction:答复}`。只验收本轮正式送验信，核对成果与验证范围。
- 核对 `items[].worktree`。本机隔离事项获准合并时，验收加 `merge:true,head,target_head`。打回复用原工作树，跨端成果单独核对和集成。
- `task_review {task_id,item_id,reply_id,approved}` 的 `reply_id` 填送验信 id。通过省略 `text`。打回只写差距和可独立执行的补做要求，原会话收到新一轮工作信，不附旧正文。目标失效会回滚。
- 异常信按 `dispatch_refs` 逐行核对任务和轮次。结果不明勿重发。确需撤销或改派时用 `task_stop`，已尝试投递须核实原执行停止并在 `verified_stop` 写明依据。

事项均完成或取消、至少完成一项且无未决轮次后，整体验收并用 `task_close` 交付。结论简述成果、未验项和风险。已合入原目标或默认分支的工作树会自动复查，保留原因见 `development`。获准后核对 `task_get.development`，用 `task_merge {task_id,version,project_id,head,target_head}` 本地合并。系统自动定位或临时检出目标。收到 `merged_commit` 即已合并，`cleanup_warning` 只提示保留目录。合入后回查 `task_get` 的 `development` 和 `cleanup_issue`。自己的构建产物自行清理，本地托管工作树与分支交给 NoEnding 回收。
