# 派工

只有当前负责人能调用 `task_assign`。每批 1 至 100 个不同事项，每项必填 `item_id` 和 `instruction`。

- 自动派工用关联项目的 `project_id`，可用 `tool` 限定运行工具。多个事项放在同一批。
- 延续指定会话的工作时，用 `session_id` 代替 `project_id`。目标不可用时不自动换人。
- 独立复核在开发完成后单独派发，传 `project_id` 和 `independent_review: true`，跳过本任务已接单的非复核执行会话。

```json
{"task_id":"任务ID","assignments":[{"item_id":"事项ID","project_id":"项目ID","instruction":"修复断线重连后阅读位置丢失的问题，附回归测试。"}]}
```

`instruction` 原样作为工作信正文（限 64 KiB），写清范围、依赖、产出和验收标准。内部任务自动派给本智能体其他会话，指定给其他智能体、普通会话或对端时不附内部标题。派工不扩大权限。

指定会话可用 `task_targets {task_id,project_id?}` 查本机候选。跨设备先查 `task_projects`，按设备和 `matching_project_ids` 核对项目。自动派工先将目标项目加入任务的 `project_ids`。指定会话用 `task_targets {task_id,workspace_id}` 查询。互联 ID 保留完整的 `peer:<连接ID>:` 前缀。

逐项核对结果。`error` 表示未派出，`queued` 仅表示排队。接单无需再提醒。已接单、未送验时用 `task_append {task_id,dispatch_id,instruction}` 追加要求。结果不明先用 `task_get` 核实，勿重复派发。
