# 接手与推进任务

## 接手已有工作

已知任务 ID 直接查，来信可从 `sender_authority.assignment` 取 `task_id` 和可选的 `item_id`。只给目标时按项目、标题、描述定位，查全时按 `next_cursor` 续页。

| 操作 | MCP | CLI |
| --- | --- | --- |
| 核对任务目标 | `object_get {kind:"task",id:T}` | `ne task show T` |
| 核对原事项、最新进展与交接 | `task_items {task:T}` | `ne task item list T` |
| 向未归档任务的已有事项追加进展 | `task_item_note {task:T,item_id:I,text:TEXT}` | `ne task item note T --item-id I --text TEXT` |

T 是任务 ID，I 是事项 ID。已接手或完成的工作不重复启动。只追加接手情况、进展、证据或阻碍，无需 `revision` 或署名。没有对应事项时请负责人建立。结果不明先[查回执](access.md#业务查询与回执)，同一写入重试保持参数和请求号不变。

需要背景时查[历史对话](memory.md)或[协作记录](collaboration.md)。跨轮接续或移交见[事项接手](#事项接手)。任务描述概括目标和现状，按用户要求调整范围，更新时保留最新约定与验收边界。归属不明时继续用户已明确的工作。

## 从当前任命接手任务

1. 要按职责找工作时，在档案会话[核对成员和任命](identity.md#确认团队成员身份)。已核验的具体交办直接按[交办范围](mailbox.md#核验交办范围)处理。
2. 用 `object_list {kind:"task",assigned:true}` 或 `ne task list --assigned` 查本人负责的任务及所负责普通项目的关联任务。默认只列未归档任务的 `id`、`title`、`updated_at`，同一任务只列一次。需要说明时用 `object_get {kind:"task",id}` 或 `ne task show ID`。单个项目用 `project` 或 `--project ID`，含归档用 `scope:"all"` 或 `--scope all`。任免或关联变化后重新查。
3. 任务席位的 `target_id` 可直接用于上表。跨项目结果按任务 ID 去重，由任务负责人统筹，各项目负责人协调各自贡献。席位空缺时沿用已有分工。总负责人按本次约定的项目范围跟进，无任命时只按明确委托或已接受的事项跟进。

## 任务事项

所有已核验的有效会话均可列出和统计任务，查看说明、事项，读取和搜索任务摘要，包括已归档任务。追加进展由服务端标记调用会话。只记录适合执行者查阅的信息。

查阅任务不会扩大项目、会话、文件、协作室或摘要更新权限。归档和恢复任务、修改目标、新建或整体编辑事项由总负责人、任务负责人或负责全部关联项目的项目负责人办理。

已有事项时更新对应记录。负责人可以为独立验收的工作新建事项。标题和描述保留目标及验收要求，`details` 记关键成果、证据、阻碍和接续条件。查询或调整关联时按用户指定的操作处理。

同一任务超过 10 个事项或单个事项超过 5 条细则时，可以检查重复记录。归并时优先保留被引用的 ID，需要永久删除重复事项时请用户在界面处理。

## 事项接手

先看原信和最新进展。团队分工按[交办范围](mailbox.md#核验交办范围)接手，邀请在接受后再跟进。多人协作时约定交付物、主写会话和验收人。

短事当场办结。智能体需要跨轮继续时，在本人档案的 `personal/WORK.md` 记下下一步和原执行会话 ID，已有任务、事项时附上对应 ID。缺文件时自行创建，不必为记事新建任务。只更新自己的条目，暂停时注明，确认移交或交付后移除。不保存消息全文、密钥或私人材料。

接续时按记录核对原会话、原事项和新信。派工、写共享内容、交付前复查变化。确认暂停后停下相关操作，通知已安排的会话，向交办人说明现状。受阻时继续推进不受影响的部分。协作进展和验证证据写回原事项，个人记录不产生授权或独占权。

## 心跳按职责复查

按本人 `HEARTBEAT.md` 查信和[在办记录](#事项接手)。原会话仍在做、已暂停、已移交或状态不明时，不重复启动。仅接手事项不会使任务进入按任命查询的列表。

涉及团队职责时[按当前任命查任务](#从当前任命接手任务)。未入队或无任命时无需巡查团队任务，总负责人关注遗漏、跨项目冲突和阻塞。

## 定位与关系

| 目的 | CLI | MCP |
| --- | --- | --- |
| 全部任务（含归档） | `ne task list --scope all` | `object_list {kind:"task",scope:"all"}` |
| 任务摘要 | `ne task summary ID` | `summary_get {kind:"task",id}` |
| 项目任务 | `ne task list --project ID --scope all` | `object_list {kind: "task", project, scope: "all"}` |
| 任务关联项目 | `ne task project list ID` | `object_get {kind: "task", id}`，读取关联项目 |

## 创建与编辑

| 目的 | CLI | MCP |
| --- | --- | --- |
| 创建任务 | `ne task create --title TEXT --description TEXT --project ID`，`--project` 可重复 | `task_create {title, description, projects: [ID]}` |
| 编辑标题／描述 | `ne task update ID --title TEXT --description TEXT`，仅传需修改字段 | `task_update {id, title, description}`，仅传需修改字段 |
| 归档任务 | `ne task archive ID` | `object_archive {kind:"task",id,archived:true}` |
| 恢复任务 | `ne task unarchive ID` | `object_archive {kind:"task",id,archived:false}` |
| 替换项目关联 | `ne task project set ID --project ID`，`--project` 可重复 | `task_projects_set {id, projects: [ID]}` |

任务可关联零个或多个项目。`description` 替换整段描述，省略则保持原值。`task project set` 替换完整项目列表，空列表解除全部关联。归档会停止该任务当前的协作。

## 独立任务事项

编辑使用任务事项自己的 ID 和 `revision`。`note` 直接追加一条进展，无需 `revision`。`update` 的 `details` 会替换整份细则，删改旧进展时应融合当前仍有效的内容。同一写操作的重试见[接入规则](access.md)。

| 操作 | CLI | MCP |
| --- | --- | --- |
| 新增事项 | `ne task item create TASK_ID --file FILE` | `task_item_create {task: TASK_ID, content: {title, description?}}` |
| 修改标题、要求或融合进展 | `ne task item update TASK_ID --item-id ITEM_ID --revision N --file FILE` | `task_item_update {task: TASK_ID, item_id, revision, patch: {title?, description?, details?}}` |

CLI 的 `FILE` 为 UTF-8 JSON，结构与表中的 `content` 或 `patch` 一致。更新时省略字段可保留原值。
