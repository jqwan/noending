# 查重与规划

本工作区的有效会话都能查任务。查重时省略 `mine`，按 `next_cursor` 传 `after` 续页。

- `task_list {}` 默认查当前项目。无项目时查整个工作区。
- `scope:"all"` 查全部项目，`project_id` 指定单个项目。
- 未指定项目时，`mine:true` 跨项目查本人负责的任务，`pending_changes:true` 跨项目查待核对变化。两者可组合。用 `dispatch_id` 跨项目定位派工所属任务。
- 用 `task_get` 核对目标和 `lead_session_id`，活动用 `before` 续页。

`task_create` 的 `description` 写目标、范围与验收标准。按独立成果拆 `items`，每项只传 `{title}`，按返回顺序取 `item_id`。

用 `object_list {kind:"project"}` 查项目。普通项目和智能体项目可混合关联，至少选一个本地项目，联机项目可附加。省略 `project_ids` 默认关联当前项目。显式传入时只关联所列项目，无项目会话必须指定。

负责人按 `version` 调 `task_update`。改标题、描述或项目会使在途轮次失效，先核实进度。新增用 `item_create`，按 `revision` 调 `item_update` 改名或改状态，先处理未决轮次。版本冲突先重读。
