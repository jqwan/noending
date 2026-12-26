# 查重与规划

`task_list` 可按 `project_id` 筛选，传 `after:next_cursor` 续页。`task_get` 核对目标和 `lead_session_id`，活动用 `before` 续页。

`task_create` 的 `description` 写目标、范围与验收标准。按独立成果拆 `items`，每项只传 `{title}`，按返回顺序取 `item_id`。

至少关联一个本地项目。普通会话自动保留本项目，无项目会话须传本地普通项目。智能体省略或传空 `project_ids` 时创建内部任务，范围固定。用 `object_list {kind:"project"}` 查本机项目，`is_agent=true` 为本人项目。远程项目只能附加到共享任务。

负责人按 `version` 调 `task_update`。改标题、描述或项目会使在途轮次失效，先核实进度。新增用 `item_create`，按 `revision` 调 `item_update` 改名或改状态，先处理未决轮次。版本冲突先重读。
