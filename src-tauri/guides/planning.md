# 查重与规划

- 用 `task_list` 查重，可按 `project_id` 筛选，用 `next_cursor` 作 `after` 续页。`task_get {task_id}` 返回 `lead_session_id` 和进度，活动用 `before` 续页。
- 无匹配时用 `task_create {title,description,project_ids?,items?}`。任务描述写目标、范围和验收标准。`items` 按独立成果拆分，每项只传 `{title}`，按返回顺序取 `item_id`。
- 至少关联一个本地项目。普通项目会话自动关联并保留本项目，无项目会话须指定本地普通项目。智能体做共享工作时显式传普通项目 `project_ids`，省略或空数组默认关联本人智能体项目。
- 智能体内部任务只关联本人项目，创建后不能切换范围。查本机项目用 `object_list {kind:"project"}`，`is_agent=true` 标识本人项目。远程项目只能附加到共享任务，见 `guide=dispatch`。
- 负责人用 `task_update {task_id,version,...}` 调整任务。改标题、描述或项目会使在途轮次失效，先核实进度。新增工作用 `item_create {task_id,title}`。
- `item_update {task_id,item_id,revision,title?,status?}` 可改标题或状态。自办开工或重开用 `active`，完成用 `completed`，取消用 `cancelled`。先处理未决调度，版本冲突时重读。
