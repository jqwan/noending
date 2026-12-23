# 跟进与验收

优先处理异常和送验。没有反馈且无其他工作时再查进度。`task_list {mine:true,pending_changes:true}` 查待跟进任务，`task_get` 核对活动、事项与调度。确认 `can_manage`，比较 `activity_cursor` 和 `reviewed_through`，只对已核实的最新快照单独调用 `task_update {task_id,version,reviewed_through}`。

负责会话检查 `task_get` 的 `reconcile_pending`。若回信已到但关联失败，逐条用 `task_update {task_id,version,reconcile_message_id}`，传待核对条目的完整 `message_id`。此操作仅补原轮次的关联，不发新信。已失效轮次的反馈仅留历史，已送达的事实和停止核实要求仍保留。

一个事项同时仅一轮有效。异常撤销或改派用 `task_stop {task_id,dispatch_id,reason,verified_stop?}`。已尝试投递时必须核实原会话已停止并传 `verified_stop` 依据。迟到反馈只记入旧轮。正常验收不需额外结束调度。

## 验收

- 用 `mailbox_receive {request_id}` 收取回信，按 `reply_to` 对照原信。`type=normal` 的 `feedback` 标明送验或受阻。最新有效回信指定 `feedback=review` 时，事项显示 `review`。指定 `feedback=blocked` 时，事项仍为 `active`，另有 `blocked:true`，先协调解决。两者均由回信决定，勿手动设置。`counts.blocked` 统计受阻事项，`counts.replies` 统计已有回信的有效轮次。
- 派工验收用 `task_review {task_id,item_id,reply_id,approved}`。核实收尾后传本轮最新有效回信 ID。通过只传 `approved:true`。打回传 `approved:false` 并加 `text` 写补做要求，系统向原会话发新一轮工作信。原目标失效时整次回滚。各轮结果见 `dispatches[].approved`。
- 自办完成用 `task_review {task_id,item_id,revision,approved:true,text}`，传当前事项版本，结论写在 `text`。事项的 `conclusion` 仅记录自办结论或取消原因。重开后需要派工时另用 `task_assign`。
- 全部事项通过或注明取消原因，至少一项通过，未决轮次处理完，整体验收后用 `task_close {task_id,version,conclusion}` 交付。

按用户验收标准复核成果，不把私信全文写入共享结论。交付时说明结果、未覆盖项与风险，提交、推送或发布须有相应授权。
