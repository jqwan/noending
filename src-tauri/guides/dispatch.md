# 选择与调度

当前负责人按委托范围指派。独立事项可并行，避免同时写同一文件。每批 1 至 100 个不同事项。`task_assign` 每项必填 `item_id`，另选一种目标。

- 默认传已关联普通项目的 `project_id`，系统随机选择可执行会话，无需先查候选。可选填 `tool`（如 `codex`）。
- 指定 `session_id` 可派给系统项目以外任意具备执行能力的其他会话。指定目标不可用时不自动换人。

`task_targets {task_id,after?,limit?}` 查本机候选。可加 `project_id` 筛项目，或加 `workspace_id` 查个人互联设备，两者互斥。用 `next_cursor` 作 `after` 续页。

跨设备先用 `task_projects`。指定会话从 `workspaces` 取 `workspace_id`。自动派工从 `items` 按设备及 `matching_project_ids` 核对普通项目，将选定的 `id` 加入任务的 `project_ids`。互联项目和会话均保留完整的 `peer:<连接ID>:` 前缀。

独立复核可在自动派工项传 `exclude_session_ids` 排除开发会话。限同设备的完整会话 ID，仅本轮及其重试生效。对端不支持时先升级，勿去掉名单重发。

```json
{"task_id":"任务ID","assignments":[{"item_id":"复核事项ID","project_id":"项目ID","exclude_session_ids":["开发会话ID"]}]}
```

可传顶层 `version` 和各项 `revision` 锁定版本。系统用标题、编号、轮次和事项描述生成工作信（限 64 KiB），收信时另附回信提示。派工不扩大权限。

核对 `assignments`，有 `error` 的项未派出，`queued` 仅表示排队。执行方查收即接单，无需另发提醒。自动派工仅在确认未发出时于原项目重试一次。异常时用 `task_get` 核对 `dispatches` 和原会话状态，可能已发出时勿重投。
