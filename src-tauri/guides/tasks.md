# 任务协作

讨论时只读。接续先用 `task_list`，本人负责查 `scope:"leading"`，接单查 `scope:"assigned"`（`handoff`）。执行看 `execution`。

1. 已知任务查 `task_get`。延续已有成果优先复用原任务，已交付的由负责人用 `task_update` 重开（`handoff`）。返工用 `item_update` 重开原事项，扩展范围用 `item_create` 补充事项。新目标用 `task_list` 查重，省略 `mine`，跨项目传 `scope:"all"`。
2. 独立目标用 `task_create` 写清要改变的行为和验证办法，当前会话负责。独立开发用 `development:true`（`planning`）。
3. 负责人按可验收的成果拆分，优先用 `task_assign` 派发可独立推进的事项，逐项核对投递，再做自办部分（`dispatch`）。
4. `task_get` 看进度，查信处理求助和送验。派工用 `task_review` 验收或打回，自办用 `item_update`。整体验收后 `task_close`，简报结果和未验项（`review`）。需定时跟进见 `schedule`。

按需用 `workspace_tools` 传 `guide` 查括号中的页，或传 `name` 查参数和入口 `via`。
