# 接手与推进任务

## 接手已有工作

已知 ID 直接 `object_get {kind:"task",id}` 核对目标与关联项目，`task_items {task:id}` 查事项和进展。按[来信范围](mailbox.md)执行。所有已核验有效会话均可查任务、事项和摘要，含归档。未归档的已有事项可 `task_item_note {task:id,item_id,text}` 追加进展、证据或阻碍，自动署名，无需版本。缺事项请负责人建立。

## 从当前任命接手任务

`object_list {kind:"task",assigned:true}` 返回本人负责及所负责普通项目关联的未归档任务。指定单个项目用 `project` 替代 `assigned`，含归档用 `scope:"all"`。保留筛选按 `next_cursor` 续页，按 ID 去重。跨项目由任务负责人统筹，项目负责人协调各自贡献。空缺时沿用已确认分工。任命或关联变化后重查。

## 事项接手

先看原信和最新进展。邀请在接受后跟进，约定交付物、主写会话和验收人。跨轮时在本人 `personal/WORK.md` 记下一步、原会话 ID 和已有任务、事项 ID。缺文件可建，只改本人条目，勿存私密材料或消息全文。记录不产生授权或独占权。

接续、派工和交付前核对原会话、事项和新信。暂停要注明并通知相关人。受阻继续独立部分。证据写回原事项，交付或确认移交后清理个人条目。

## 心跳按职责复查

按 `HEARTBEAT.md` 查信和在办记录。原会话仍在做、暂停、移交或状态不明时不重复启动。接手事项不会自动进入职责列表。涉及团队时[核对任命](identity.md)，未入队或无任命不巡查。总负责人按约定检查遗漏、跨项目冲突和阻塞。

## 创建与编辑

总负责人、任务负责人或负责全部关联项目的项目负责人管理任务与事项。[按需调用](service.md)，只传要改的字段。

- `task_create {title,description,projects:[ID]}`，`task_update {id,title,description}` 整段替换描述。
- `task_projects_set {id,projects:[ID]}` 全量替换，空列表解除全部。`object_archive {kind:"task",id,archived:true}` 归档会停止协作，`false` 恢复任务。
- `task_item_create {task,content:{title,description?}}` 新增事项。`task_item_update {task,item_id,revision,patch:{title?,description?,details?}}` 用事项版本，`details` 全量替换，保留有效进展。
