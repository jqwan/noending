# 派工

仅负责人用 `task_assign`，每批 1 至 100 个不同事项。工作信原样送达，简述目标、必要约束和验收标准，不重复任务背景。派工不扩大历史和信箱权限。

```json
{"task_id":"任务ID","assignments":[{"item_id":"事项ID","project_id":"项目ID","instruction":"修复断线后阅读位置丢失，补重连回归测试。"}]}
```

- 自动分配用关联项目 `project_id`，普通项目和智能体项目规则相同，可限 `tool`。开发后独立复核加 `independent_review:true`。
- 指定会话改传 `session_id`，不可用时不换人。用 `task_targets` 查候选。
- 联机派工沿用本机规则。跨设备先用 `task_projects` 核对设备和 `matching_project_ids`。自动分配须关联目标项目，指定会话按 `workspace_id` 查候选。保留完整 `peer:` 地址。
- 同一仓库并行开发时，负责人可为需要隔离的事项加 `isolated:true`，默认不隔离。系统从派工时的 HEAD 创建独立分支和工作树，不带入未提交改动，无需预建分支。跨设备须双方支持且执行端有该提交。准备失败时核实原因，勿改用主目录执行。

逐项查结果。`error` 未派出，`queued` 仅排队，存疑查 `task_get`，勿重发。接单后至送验前用 `task_append {task_id,dispatch_id,instruction}` 只写变化。
