# 选择与调度

当前负责人按委托范围指派。独立事项可并行，避免同时写同一文件。每批 1 至 100 个不同事项。`task_assign` 每项必填 `item_id` 和 `instruction`，另选一种目标。

- 传关联项目的 `project_id` 自动选择执行会话。内部任务只选本智能体其他会话，没有可用分身时不自动新建。可选填 `tool`（如 `codex`）。
- 指定 `session_id` 可派给系统项目以外任意具备执行能力的其他会话。指定目标不可用时不自动换人。

`task_targets {task_id,after?,limit?}` 查本机候选。可加 `project_id` 筛项目，或加 `workspace_id` 查个人互联设备，两者互斥。用 `next_cursor` 作 `after` 续页。

跨设备先用 `task_projects`。远端关联不计入本地项目数。指定会话从 `workspaces` 取 `workspace_id`。自动派工从 `items` 按设备及 `matching_project_ids` 核对普通项目，将选定的 `id` 加入任务的 `project_ids`。互联项目和会话均保留完整的 `peer:<连接ID>:` 前缀。

独立复核可在自动派工项传 `exclude_session_ids` 排除开发会话。限同设备的完整会话 ID，仅本轮及其重试生效。对端不支持时先升级，勿去掉名单重发。

```json
{"task_id":"任务ID","assignments":[{"item_id":"复核事项ID","instruction":"独立复核断线重连后能否恢复阅读位置，回报验证结果。","project_id":"项目ID","exclude_session_ids":["开发会话ID"]}]}
```

`instruction` 原样作为工作信正文（限 64 KiB），写清本轮范围、依赖、产出和验收标准。内部任务指定给其他智能体、普通会话或对端时不附任务和事项标题，对方只能看到你写的工作内容。可传顶层 `version` 和各项 `revision` 锁定版本。派工不扩大权限。

已接单且未送验时，用 `task_append {task_id,dispatch_id,instruction}` 补充本轮要求，无需另发信或重新派工。执行会话用 `task_report` 报进度、求助或送验；送验后本轮报告锁定，补做由负责人打回。

核对 `assignments`，有 `error` 的项未派出，`queued` 仅表示排队。执行方查收即接单，无需另发提醒。自动派工仅在确认未发出时于原项目重试一次。异常时用 `task_get` 核对 `dispatches` 和原会话状态，可能已发出时勿重投。
