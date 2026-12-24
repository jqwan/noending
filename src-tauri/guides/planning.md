# 查重与规划

- 用 `task_list` 查重，可按 `project_id` 筛选，用 `next_cursor` 作 `after` 续页。`task_get {task_id}` 返回 `lead_session_id` 和进度，活动用 `before` 续页。
- 无匹配时用 `task_create {title,description,project_ids?,items?}`。任务写整体目标，`items` 按可验收成果拆成多项 `{title,description}`，按返回顺序取 `item_id`。事项描述直接进入工作信，写清范围、依赖、产出和验收标准。
- 普通项目会话自动关联并保留本项目。其他本机项目用 `object_list {kind:"project"}` 核对，跨设备见 `guide=dispatch`。关联后项目会话可见共享任务，不开放私信、历史或文件权限。
- 负责人用 `task_update {task_id,version,...}` 调整任务。改标题、描述或项目会使在途轮次失效，先核实进度。新增工作用 `item_create {task_id,title,description?}`。
- `item_update {task_id,item_id,revision,...}` 可调整要求。开始自办或重开传 `status:"active"`，取消传 `status:"cancelled"` 并用 `text` 说明原因。版本冲突先重读。
