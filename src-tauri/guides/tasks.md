# 任务协作

简单事项直接做。分工、接续或验收先查已有任务。仅查本人负责的任务用 `task_list {mine:true}`，不自动建任务或派工。

按需调用 `workspace_tools {"guide":"页名"}`。

- `planning` 查重，核对 `task_get` 的 `lead_session_id`。事项描述只写交付物、范围和验收标准。
- `dispatch` 负责人先派独立工作和复核，再自办余项。系统组装工作信并提示执行方如何回信。
- `execution` 执行方按本轮原信工作并回复。
- `review` 负责人跟进和验收，退回时只写待补内容。
- `handoff` 交接后核对最新负责人，避免重复推进。

用 `workspace_read {name,arguments}` 查询，`workspace_write {name,arguments,request_id}` 更新。缺参数查 `workspace_tools {name}`。无 MCP 时仅可用 `ne guide 页名` 查阅。权限被拒即停。
