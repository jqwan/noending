# 任务协作

只讨论方案时只读。已接单的会话按本轮工作信执行并送验（`execution`）。

- 接续用 `task_list` 查本人负责（`scope:"leading"`）或接单（`scope:"assigned"`）的工作。已知任务用 `task_get` 核对目标和负责人。已交付的由负责人用 `task_update` 重开。返工用 `item_update` 重开原事项，扩展范围用 `item_create`（`handoff`）。
- 独立目标用 `task_list` 查重，省略 `mine`，跨项目传 `scope:"all"`。无匹配才用 `task_create` 写清目标和验证办法，由当前会话负责。独立开发用 `development:true`（`planning`）。

负责人先用 `task_assign` 派发可独立推进的事项，逐项核对投递，再做自办部分（`dispatch`）。用 `task_get` 跟进，查信处理求助。派工用 `task_review` 验收或打回，自办用 `item_update`。整体验收后用 `task_close` 交付（`review`）。定时跟进见 `schedule`。

用 `workspace_tools` 传 `guide` 查对应页，传 `name` 查参数和入口。
