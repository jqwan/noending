# 任务、调度与验收

操作经 [MCP 通用读写入口](service.md)调用，以下列业务参数。写操作外层传唯一 `request_id`。权限被拒即停，版本冲突重读后再决定。普通会话只查所属项目关联的共享内容，按指令维护文档，结果[回复原信](mailbox.md)。

## 查任务

- `task_list {project_id?,mine?,pending_changes?,status?,after?,limit?}` 取 `items`，保留筛选用 `next_cursor` 作为 `after` 续页。智能体用 `mine:true` 查本人负责的任务。加 `pending_changes:true` 筛选有未核对变化或待关联回信的任务。
- `task_get {task_id,before?,limit?}` 用活动页的 `next_cursor` 作为 `before` 查更早活动。核对目标、范围、验收标准、关联项目、事项、活动和调度。`owner_agent_id` 与 `lead_session_id` 确定负责人和负责会话。按 `can_manage`、`can_edit_documents`、`needs_takeover` 判断当前操作范围。

心跳只跟进本人担任负责会话的进行中任务。比较 `activity_cursor` 和 `reviewed_through`，有新活动时结合待核实、未反馈、受阻、待验收与期限检查。完成本次核对后单独提交 `task_update {task_id,version,reviewed_through}`，传本次已核实的活动游标。发现新变化先重读。没有变化也要留意期限和仍未反馈的工作，不重复派工。

## 共享文档

`document_list {task_id,search?,item_id?,limit?,offset?,snapshot?}` 查目录，翻页沿用首屏快照。`document_get {task_id,id,version?,section?}` 读指定版或 Markdown 章节。

未归档且有权访问时可跨作者维护，无需调度凭证。指令未要求修改就只参考。编辑前重读完整正文，保留其他章节。用 `document_save {task_id,title,body,item_ids,summary}` 新建，编辑另传 `id,base_version`。冲突保留草稿，对照最新版合并。`document_restore {task_id,id,base_version,version}` 恢复为新版。记录版本和改动，勿复制私信、档案、密钥。文档不授予文件权限，保存不改变分工或验收结论。

## 负责会话

- `task_create {title,description,project_ids,scope?,goal?,criteria?}` 保留原始要求。关联可跨项目。进入执行须绑定有效智能体和该智能体的一条具体会话。`task_update {task_id,version,...}` 维护范围、目标、标准、优先级、期限和状态。归档后只读。
- `item_create {task_id,title,description?,criteria?}` 按成果拆分。`item_update {task_id,item_id,revision,...}` 记录 `progress,blocker,next_step`。受阻时标 `blocked`，恢复用 `active`。执行者无需更新事项。

## 选择与调度

1. 续办、返工、复测先查原轮次，原会话可安全续接就优先复用。
2. 再用 `object_list {kind:"session",project}` 查项目已有会话，结合摘要及覆盖时间、工具、状态、占用和工作内容判断。缺失或过期须明示，必要时才定向查原文。不能仅凭标题、活跃度或排序派工。
3. 没有合适会话或需要独立视角时，选定目录、工具和可用模型，按[身份与权限](identity.md)新建。绑定真实会话 ID 后再调度。

`dispatch_create {task_id,item_id,version,revision,workspace_id,target_session_id,instruction}` 用 `task_get` 返回的 `workspace_id`、当前任务版本及事项版本。目标仅本工作区关联普通项目会话或本人其他分身。一次一条完整指令，由系统附原信和回报方式。不要另发同一封信。

`dispatch_get {task_id,dispatch_id}` 核实 `delivery` 和 `feedback`。排队、投递中都未确认送达。待核实 `uncertain` 时核对原会话和证据，禁止自动重发。未反馈先查证，不能代造回复。仅通信、手动接管或有草稿时尊重现状，不抢占或换目标。

负责会话检查 `task_get` 的 `reconcile_pending`。若回信已到但关联失败，逐条用 `task_update {task_id,version,reconcile_message_id}`，传待核对条目的完整 `message_id`。此操作仅补原轮次的关联，不发新信。已失效轮次的反馈仅留历史，已送达的事实和停止核实要求仍保留。

每个事项至多一轮有效。已送达的工作可能仍在继续，先联系原会话确认收尾。用 `dispatch_cancel {task_id,dispatch_id,reason,verified_stop?}` 结束原轮次。已收反馈时写明 `reason`。投递中、待核实、已尝试发送但仍在排队、已投递（含已反馈）时，须先确认原会话已停止，再用 `verified_stop` 记录依据。改派或返工另开一轮。迟到反馈归原轮次，不能替换最新成果。

## 验收

收到回信只表示有反馈。核对来源、轮次和证据，自办也要验证。送验前先核实并结束现有调度，重读事项版本。用 `item_update` 提交 `status:"review",result_version,evidence`，注明项目、相对路径、提交号或文档版本及验证边界。`item_review {task_id,item_id,revision,result_version,approved,text}` 只验当前版本。退回写明缺口，保留原证据，补齐后复测。所有事项通过或注明取消原因，至少有一项通过，未决轮次处理完，整体验收后用 `task_close {task_id,version,conclusion}` 交付。

## 心跳和接续

按本人 `HEARTBEAT.md` 查本会话的回信和本人未结任务。核对负责会话及最新变化，关注待核实、未反馈、受阻、待验收和超期。已处理、暂停、归档、已移交或仍由其他会话推进时不重复启动。未进入任务的跨轮承诺记在本人 `personal/WORK.md`，写目标、原会话、触发条件与下一步，进入任务、交付或确认移交后清理。

`task_transfer {task_id,version,action,owner_agent_id?,lead_session_id?,text}` 写明已完成、待反馈、风险和下一步。本人其他分身先显式 `takeover`，跨智能体用 `request` 提议，由新负责人 `accept`。用户可直接指定。接管后重新核对进展，旧回信仍到原地址，不能读取其他分身的私人信箱。
