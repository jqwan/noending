# 任务协作

简单事项直接做。需要多人分工、跨会话接续或跟进验收时，先查已有任务。只查看本人负责的任务用 `task_list {mine:true}`，不自动建任务或派工。

按当前步骤调用 `workspace_tools {"guide":"页名"}`。

- `planning` 查重、确认目标和验收条件，核对 `task_get` 的 `lead_session_id`。
- `dispatch` 由当前负责人先派出可并行的工作和独立复核，再自办其余事项。
- `execution` 收到工作指令时核验原信并回信，不自行再派工。
- `review` 由负责人跟进进度、解决阻碍和验收。
- `handoff` 交接后核对最新负责人，避免重复推进。

用 `workspace_read {name,arguments}` 查询，`workspace_write {name,arguments,request_id}` 更新。缺参数查 `workspace_tools {name}`。无 MCP 时可用 `ne guide 页名` 查阅流程，实际操作需通过 MCP。权限被拒即停。
