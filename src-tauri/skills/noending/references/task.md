# 接手与推进任务

## 接手已有工作

已知 ID 直接 `object_get {kind:"task",id}` 核对目标与关联项目，`task_items {task:id}` 查事项和进展。按[来信范围](mailbox.md)执行。所有已核验有效会话均可查任务、事项和摘要，含归档。未归档的已有事项可 `task_item_note {task:id,item_id,text}` 追加进展、证据或阻碍，自动署名，无需版本。缺事项请负责人建立。

## 从当前任命接手任务

`object_list {kind:"task",assigned:true}` 返回本人负责及所负责普通项目关联的未归档任务。指定单个项目用 `project` 替代 `assigned`，含归档用 `scope:"all"`。保留筛选按 `next_cursor` 续页，按 ID 去重。跨项目由任务负责人统筹，项目负责人协调各自贡献。空缺时沿用已确认分工。任命或关联变化后重查。

## 事项接手

查原信、原执行会话和最新进展。已有人推进就联系该会话。邀请在接受后跟进，约定交付物、主写会话和验收人。普通项目会话可直接用原事项和回信交接。

档案会话有跨轮承诺时，在本人 `personal/WORK.md` 留一条。没有任务也能记，缺文件可建。写明给谁什么结果、下一步及触发条件、原执行会话 ID，已有任务和事项附 ID。只改自己负责的条目。记录不授予权限或独占权。

- 接续时核对最新变更。暂停注明原因并通知有关的人。受阻时继续能独立完成的部分。
- 移交时说明已完成、待验证和下一步。收到对方明确接手的回复或进展后，才清理自己的条目。
- 交付时把结果、证据与未覆盖项写回已有事项，告知委托人，清理已兑现的承诺。可复用的方法另记[个人经验](memory.md#个人记忆)。

## 心跳按职责复查

按 `HEARTBEAT.md` 查信和在办记录。原会话仍在做、暂停、移交或状态不明时不重复启动。接手事项不会自动进入职责列表。涉及团队时[核对任命](identity.md)，未入队或无任命不巡查。总负责人按约定检查遗漏、跨项目冲突和阻塞。

## 创建与编辑

总负责人、任务负责人或负责全部关联项目的项目负责人管理任务与事项。[按需调用](service.md)，只传要改的字段。

- `task_create {title,description,projects:[ID]}`，`task_update {id,title,description}` 整段替换描述。
- `task_projects_set {id,projects:[ID]}` 全量替换，空列表解除全部。`object_archive {kind:"task",id,archived:true}` 归档会停止协作，`false` 恢复任务。
- `task_item_create {task,content:{title,description?}}` 新增事项。`task_item_update {task,item_id,revision,patch:{title?,description?,details?}}` 用事项版本，`details` 全量替换，保留有效进展。
