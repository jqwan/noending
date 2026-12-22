---
name: ne-brief
description: 生成 NoEnding 当前会话的工作简报，汇总任务和信箱。
---

仅查询，不领取唤醒事件、标读、回信、派工或更新进度。

1. 并行查询 NoEnding MCP 的 `workspace_read {name:"task_list",arguments:{mine:true}}` 和 `mailbox_list {}`。前者用 `next_cursor` 作 `after`，后者作 `cursor`。未查完只报告已查范围，失败单独注明。
2. 默认只列未结任务。看 `counts` 的完成数、待验收、受阻、待核实及回信，必要时用 `workspace_read` 的 `task_get {task_id}` 核实具体事项和最近进展。未读信仅统计数量，避免暴露私信。不要把同一封回信和它对应的事项算作两件事。
3. 先说最需要用户决定的事，再列进展、阻碍和下一步建议。省略空栏，没有待办时一句话即可。

没有 MCP 工具时先用 `ne session identity` 核验，用 `ne task list --mine` 和 `ne mailbox list` 查询。身份或权限被拒即停。
