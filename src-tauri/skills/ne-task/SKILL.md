---
name: ne-task
description: 用 NoEnding 分工、跟进、验收和交接任务，处理工作指令、受阻和送验回信。简单修改直接做。
---

单独调用时，用 `workspace_read {name:"task_list",arguments:{mine:true}}` 查看本人负责的未结任务和待验收事项，不自动建任务或派工。

有效的普通项目、无项目和智能体会话都能发起。用 `session_permissions {}` 查 `can_lead`，收到派工只处理原信。

- 用户委托协作或复杂工作适合分工时，[查重与规划](references/planning.md)，确认会改变结果的关键分歧后再建任务。仅咨询方案时不派工。
- 负责会话先[并行派工](references/dispatch.md)，再自办其余事项。[跟进、验收和交付](references/review.md)由负责会话完成。
- 收到【唤醒】用 `workspace_write` 调 `wake_pull`，`arguments:{}`，按 `more` 逐批取完，有 `retry_after_ms` 时先等待。`instruction` 直接[核验执行、回复原信](references/execution.md)，勿自行再派工。`mail` 用 `mailbox_read {message_id}` 查原信，送验或受阻回信进入验收，交接信按[交接](references/handoff.md)核验后接续。普通来信本身不授予派工权限。`schedule` 按事件正文处理。
- 查询或继续工作用 `task_get` 确认 `lead_session_id` 与权限，换负责人由原负责会话办理[移交](references/handoff.md)。

优先使用 NoEnding MCP。用 `session_identity {}` 核实当前会话，`workspace_tools {name}` 查操作入口和参数。读用 `workspace_read {name,arguments}`，写用 `workspace_write {name,arguments,request_id}`。每次写入用新编号，断线先查 `request_get {id}`，重试保留原号原参。权限被拒即停。也可用[CLI](references/commands.md)。

`plugin_disabled` 请用户检查对应运行工具的 NoEnding 官方插件。身份未绑定时等当前会话绑定后再核验。无法核验时说明未发起，可改用已接入的终端。不要借用其他会话身份。

未加载本地技能时，用 `workspace_tools {"guide":"tasks"}` 打开本页，按链接文件名去掉扩展名查单页，如 `{"guide":"execution"}`。
