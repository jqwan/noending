# 查重与规划

1. 用 `task_list` 查可见任务，有明确项目时可传 `project_id`。再用 `task_get {task_id}` 核对目标、进展和负责会话。`mine:true` 只查本会话负责的任务，跨会话查重时别加。列表用 `next_cursor` 作 `after` 续页，活动用 `before`。重合时沿用原任务，非负责人先协商或交接（`guide=handoff`）。
2. 按独立交付物拆事项。任务描述写整体目标，事项 `description` 直接作为工作要求，写清产出、范围、必要依赖和验收证据。收信时系统提示回信规则。需求有歧义时先调研，再向用户确认关键取舍。
3. 用 `task_create {title,description,project_ids?,items?}`。`items` 可传多项 `{title,description}`，按返回顺序取 `item_id`。当前会话自动负责。普通项目会话自动关联本项目并保留关联。无项目会话可自办或指定会话执行。按项目自动派工前先关联目标普通项目。
4. 本机项目用 `workspace_read {name:"object_list",arguments:{kind:"project"}}` 核对，跨设备见调度（`guide=dispatch`）。关联项目会让该项目会话看到任务共享内容，不开放历史、私信或文件权限。按工作需要关联，不写入私密信息。
5. 负责会话用 `task_update {task_id,version,...}` 更新范围、优先级或期限。补充事项用 `item_create {task_id,title,description?}`。`item_update {task_id,item_id,revision,...}` 可调整要求，传 `status:"active"` 开始自办或重开，取消传 `status:"cancelled"` 和说明 `text`。版本冲突先重读。
6. 改任务标题、描述或关联项目会使在途轮次失效。调整前先核实执行进度。补充工作可新增事项，避免把进展写进任务描述。
