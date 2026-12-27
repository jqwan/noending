# 任务协作

只查进度或讨论时只读。目标不明先澄清。已接单按工作信执行（`execution`）。

1. 中断接续用 `task_context`（`handoff`）。已知任务用 `task_get`。发起前用 `task_list` 查重，省略 `mine`。默认查当前项目，跨项目传 `scope:"all"`。已有任务找现任负责人协调（`handoff`）。
2. 无匹配时用 `task_create` 创建任务和事项，当前会话负责。独立开发用 `development:true`（`planning`）。
3. 负责人先用 `task_assign` 派出独立工作，逐项核对投递，再做自办事项（`dispatch`）。
4. `task_get` 看进度，查信处理求助和送验。派工用 `task_review` 验收或打回，自办用 `item_update`。整体验收后 `task_close`，简报分工、结果及未验项（`review`）。

按需用 `workspace_tools` 传 `guide` 查括号中的页，或传 `name` 查参数和入口 `via`。
