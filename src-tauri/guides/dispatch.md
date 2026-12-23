# 选择与调度

只有当前负责会话可以指派。先派出独立工作，按依赖分批。复核与开发分开，避免并行写同一文件。能发起协作不代表能接收指令或被自动唤醒。

`task_assign` 每项必填 `item_id`，以下两种方式二选一。

- 默认传已关联普通项目的 `project_id` 自动派工，无需先查候选。系统随机选择合格会话，不查历史，仅在受信条件下启动。可选填 `tool`（如 `codex`）。
- 指定 `session_id` 可派给任意具备执行能力的其他会话，包括未关联项目、无项目和其他智能体的会话。排除系统项目。指定目标不可用时不自动换人。

用 `task_targets {task_id,after?,limit?}` 查本机候选。可加 `project_id` 筛项目，或加 `workspace_id` 查个人互联设备，两者互斥。用 `next_cursor` 作 `after` 续页。

独立复核时在对应的 `assignments[]` 项传 `exclude_session_ids`（字符串数组），排除参与开发的会话。仅限 `project_id`，不传则照常分配。本机用本机会话 ID，互联用与目标项目同一设备的完整 `peer:<连接ID>:<会话ID>`。仅本轮及其重试生效。对端不支持时先升级，勿去掉名单重发。

跨设备先用 `task_projects`。指定会话时从 `workspaces` 核对设备并取 `workspace_id`。自动派工时从 `items` 按设备及 `matching_project_ids` 核对普通项目，将选定的 `id` 加入任务的 `project_ids`。互联项目和会话均保留完整的 `peer:<连接ID>:` 前缀。

事项描述即工作要求，写明限制、验收标准和允许改动的范围。工作信限 64 KiB。派工不扩大历史、私信、任务或文件权限。`task_assign` 一次可指派 1 至 100 个不同事项。

```json
{"task_id":"任务ID","assignments":[{"item_id":"复核事项ID","project_id":"项目ID","exclude_session_ids":["开发会话ID"]}]}
```

逐项核对返回的 `assignments`，有 `error` 的项未派出。可传顶层 `version` 和各项 `revision` 锁定版本。执行会话查收到本轮有效工作信（`guide=execution`）才算接单，勿另发提醒。

自动派工仅在确认未发出时重试，限原项目，最多一次。收到异常通知用 `task_get` 核对 `dispatches` 和原会话状态。可能已发出时勿重投，尊重手动接管和草稿。
