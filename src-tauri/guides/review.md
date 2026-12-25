# 跟进与验收

查共享进度用 `task_get {task_id}`（不含私信），查本人待跟进任务用 `task_list {mine:true,pending_changes:true}`。仅查询不改变进度。负责人要标记已核对时，单独调 `task_update {task_id,version,reviewed_through}`，填已核实的最新 `activity_cursor`。

## 验收派工

- `task_get {task_id}` 的 `items[].progress` 仅显示本轮最新临时进度和更新时间，不含私信。`mailbox_receive {request_id}` 查求助信和送验信；求助用 `mailbox_reply` 回答执行会话，送验需核对成果。进度报告不等于已完成。
- 核实工作收尾后用 `task_review {task_id,item_id,reply_id,approved}`，不传 `revision`。`reply_id` 填本轮送验信的 `id`。通过传 `approved:true`，省略 `text`。退回传 `approved:false`，`text` 写下一轮完整要求，原样发给原会话，不附上轮内容。原目标失效时整次回滚。
- 派工异常信的 `dispatch_refs` 与正文逐行对应。按 `task_id` 查 `task_get`，用 `dispatch_id` 找到该轮，核实投递、接单和反馈。结果不明勿重发。
- 异常撤销或改派用 `task_stop {task_id,dispatch_id,reason,verified_stop?}`。已尝试投递时，核实原会话已停止并传 `verified_stop` 依据。正常验收无需此步。

## 自办与交付

自办完成用 `item_update {task_id,item_id,revision,status:"completed"}`。确认所有事项已完成或取消、至少完成一项且无未决轮次。整体验收后用 `task_close {task_id,version,conclusion}` 交付。结论概括成果、未验项和风险，不贴私信原文。
