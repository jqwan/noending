# 接手与推进任务

## 接手已有工作

用户给了任务 ID 就用该 ID 查任务和事项。只给了目标时，在相关项目里按标题、描述和本次范围定位。接续时找最近已确认的进展和未验收事项，背景不足可查协作摘要或[历史对话](memory.md)。分工按[当前协作](collaboration.md)核对。

任务描述概括「目标」和「现状」，用户明确调整目标时才扩大范围。当前工作归属不明确时，继续完成用户请求。任务写入只记录范围内的工作。更新现状时融合用户最新描述，保留仍有效的要求和验收边界。

## 从团队接手任务

1. 先[确认团队、任命和关联项目](agent.md#团队与关联项目)。对每个有效的关联项目用 `ne task list --project PROJECT_ID` 查询未归档任务。查历史时按需加 `--scope all`。需要查全时按 `next_cursor` 续页，跨项目重复出现的任务按任务 ID 去重。
2. 团队没有关联项目时，从用户指定的任务、已有跟进关系、交接来信或协作邀请定位本次工作。若只有团队名称，且这些线索都缺失，说明还缺具体任务入口。
3. 对候选任务用 `ne task show TASK_ID` 和 `ne task item list TASK_ID` 核对目标、未验收事项和已确认进展。查阅当前协作记录或交接信息确认谁负责哪部分。项目关联用于确定查找范围，跟进关系用于复查，按当前明确分派和用户授权接手。执行后按范围记录结果、验证证据、待处理问题或接续条件。

## 任务事项

任务关联项目时，该项目下的会话可以记录本次工作涉及的事项、进展、验证和交接。以实际项目关联和任务范围为准，用户明确给出的限制优先。

已有事项时更新对应记录。独立验收的工作可以新建事项。标题和描述保留目标及验收要求，`details` 记关键成果、证据、阻碍和接续条件。查询或调整关联时按用户指定的操作处理。

同一任务超过 10 个事项或单个事项超过 5 条细则时，可以检查重复记录。归并时优先保留被引用的 ID，确认有效内容已保存后再删除重复项。

## 智能体跟进任务

跟进关系按智能体保存，多个会话共享。用 `ne task list --follow-up` 或 `object_list {kind:"task", follow_up:true}` 查询跟进的未归档任务。用 `ne task follow ID` / `task_follow {id}` 跟进现有任务，用 `ne task unfollow ID` / `task_unfollow {id}` 取消跟进。创建任务时可传 `--follow-up` 或 `follow_up:true` 同时建立跟进关系。

# 操作参考

## 定位与关系

| 目的 | CLI | MCP |
| --- | --- | --- |
| 查询任务详情 | `ne task show ID` | `object_get {kind: "task", id}` |
| 项目任务 | `ne task list --project ID --scope all` | `object_list {kind: "task", project, scope: "all"}` |
| 任务关联项目 | `ne task project list ID` | `object_get {kind: "task", id}`，读取关联项目 |

## 创建、编辑与归档

| 目的 | CLI | MCP |
| --- | --- | --- |
| 创建任务 | `ne task create --title TEXT --description TEXT --project ID`，`--project` 可重复 | `task_create {title, description, projects: [ID]}` |
| 编辑标题／描述 | `ne task update ID --title TEXT --description TEXT`，仅传需修改字段 | `task_update {id, title, description}`，仅传需修改字段 |
| 替换项目关联 | `ne task project set ID --project ID`，`--project` 可重复 | `task_projects_set {id, projects: [ID]}` |
| 归档／恢复任务 | `ne task archive ID` / `ne task unarchive ID` | `object_archive {kind: "task", id, archived: true/false}` |

任务可关联零个或多个项目。`description` 替换整段描述，省略则保持原值。`task project set` 替换完整项目列表，空列表解除全部关联。归档会停止该任务当前的协作。

## 独立任务事项

编辑和删除使用任务事项自己的 ID 和 `revision`。`note` 直接追加一条进展，无需 `revision`。`update` 的 `details` 会替换整份细则，删改旧进展时应融合当前仍有效的内容。同一写操作的重试见[接入规则](access.md)。

| 操作 | CLI | MCP |
| --- | --- | --- |
| 读取全部任务事项 | `ne task item list TASK_ID` | `task_items {task: TASK_ID}` |
| 新增事项 | `ne task item create TASK_ID --file FILE` | `task_item_create {task: TASK_ID, content: {title, description?}}` |
| 追加单条进展 | `ne task item note TASK_ID --item-id ITEM_ID --text TEXT` | `task_item_note {task: TASK_ID, item_id: ITEM_ID, text: TEXT}` |
| 修改标题、要求或融合进展 | `ne task item update TASK_ID --item-id ITEM_ID --revision N --file FILE` | `task_item_update {task: TASK_ID, item_id, revision, patch: {title?, description?, details?}}` |
| 永久删除 | `ne task item delete TASK_ID --item-id ITEM_ID --revision N` | `task_item_delete {task: TASK_ID, item_id, revision}` |

CLI 的 `FILE` 为 UTF-8 JSON，结构与表中的 `content` 或 `patch` 一致。更新时省略字段可保留原值。
