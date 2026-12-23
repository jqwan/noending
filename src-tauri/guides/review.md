# 跟进与验收

优先处理异常和送验。没有反馈且无其他工作时再查进度。`task_list {mine:true,pending_changes:true}` 查待跟进任务，`task_get` 核对活动、事项与调度。确认 `can_manage`，比较 `activity_cursor` 和 `reviewed_through`，只对已核实的最新快照单独调用 `task_update {task_id,version,reviewed_through}`。

一个事项同时仅一轮有效。异常撤销或改派用 `task_stop {task_id,dispatch_id,reason,verified_stop?}`。已尝试投递时必须核实原会话已停止并传 `verified_stop` 依据。迟到反馈只记入旧轮。正常验收不需额外结束调度。

## 验收

- 用 `mailbox_receive {request_id}` 收取回信，按 `reply_to` 对照原信。回信中的 `feedback` 标明送验或受阻。最新有效回信指定 `feedback=review` 时，事项显示 `review`。指定 `feedback=blocked` 时，事项仍为 `active`，另有 `blocked:true`，先协调解决。两者均由回信决定，勿手动设置。`counts.blocked` 统计受阻事项，`counts.replies` 统计已有回信的有效轮次。
- 派工验收用 `task_review {task_id,item_id,reply_id,approved}`。核实收尾后传本轮最新有效回信 ID。通过传 `approved:true`，省略 `text`。退回传 `approved:false`，`text` 只写剩余缺口和补验标准。系统将它附在事项描述后，发新一轮工作信给原会话。原目标失效时整次回滚。每轮决定绑定实际验收的回信。后续补充或迟到回信不会改写结果。各轮结果见 `dispatches[].approved`。
- 自办完成用 `task_review {task_id,item_id,revision,approved:true,text}`，传当前事项版本，结论写在 `text`。事项的 `conclusion` 仅记录自办结论或取消原因。重开后需要派工时另用 `task_assign`。
- 全部事项通过或注明取消原因，至少一项通过，未决轮次处理完，整体验收后用 `task_close {task_id,version,conclusion}` 交付。

按用户验收标准复核成果，不把私信全文写入共享结论。交付时说明结果、未覆盖项与风险，提交、推送或发布须有相应授权。
