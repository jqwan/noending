# 跟进与验收

查进度用 `task_get {task_id}`，查本人待跟进任务用 `task_list {mine:true,pending_changes:true}`。仅查询不改变进度。负责人要标记已核对时，单独调 `task_update {task_id,version,reviewed_through}`，填已核实的最新 `activity_cursor`。

## 处理回信

- `mailbox_receive {request_id}` 已返回正文。按 `reply_to` 对照派工原信，`feedback=review` 表示送验，`blocked` 表示受阻，先协调解决。一般进度反馈不等于已完成。
- 核实工作收尾后用 `task_review {task_id,item_id,reply_id,approved}`。`reply_id` 填本轮最新有效回信的 `id`。通过传 `approved:true`，省略 `text`。退回传 `approved:false`，`text` 只补充缺口和验收标准。系统自动给原会话派新一轮，原目标失效时整次回滚。
- 自办完成用 `task_review {task_id,item_id,revision,approved:true,text}`，传当前事项版本，`text` 写结论。
- 异常撤销或改派用 `task_stop {task_id,dispatch_id,reason,verified_stop?}`。已尝试投递时，核实原会话已停止并传 `verified_stop` 依据。正常验收无需此步。

全部事项已通过或注明取消原因、至少一项通过且无未决轮次，整体验收后用 `task_close {task_id,version,conclusion}` 交付。结论概括成果、未验项和风险，不贴私信原文。
