# 查重与规划

本工作区的有效会话都能查任务。查重时省略 `mine`，按 `next_cursor` 传 `after` 续页。

- `task_list {}` 默认查当前项目。无项目时查整个工作区。
- `scope:"all"` 查全部项目，`project_id` 指定单个项目。
- 未指定项目时，`mine:true` 跨项目查本人负责的任务，`pending_changes:true` 查未核对的变化（含历史）。两者可组合。用 `dispatch_id` 跨项目定位派工所属任务。
- 用 `task_get` 核对目标和 `lead_session_id`，活动用 `before` 续页。

`task_create` 的 `description` 写实际场景、要改变和保留的行为、如何验证。探索时先用小实验核实关键假设。按独立成果拆 `items`，每项只传 `{title}`，按返回顺序取 `item_id`。

单个本地 Git 项目可在创建或更新时传 `development:true`。多项目按需传 `development:[{project_id,branch?,base?}]`，`base` 是合入目标，默认当前分支。共用已有任务分支用 `{project_id,reuse_task_id}`，使用已登记的工作树用 `{project_id,root_id,base}`。从 `task_get.development` 核实目录与分支，重开后重新核对。

用 `object_list {kind:"project"}` 查项目。普通项目和智能体项目可混合关联，至少选一个本地项目，联机项目可附加。省略 `project_ids` 默认关联当前项目。显式传入时只关联所列项目，无项目会话必须指定。

负责人按 `version` 调 `task_update`。改标题、描述或项目会使在途轮次失效，先核实进度。新增用 `item_create`，按 `revision` 调 `item_update` 改名或改状态，先处理未决轮次。版本冲突先重读。
