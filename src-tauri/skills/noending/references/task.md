# 任务、调度与验收

操作经 [MCP 通用读写入口](service.md)调用，以下列业务参数。写操作外层传唯一 `request_id`。权限被拒即停，版本冲突重读后再决定。普通会话可负责跨项目任务，查阅范围限本项目关联的共享内容。作为执行方，按指令维护文档，结果[回复原信](mailbox.md)。

## 查任务

- `task_list {project_id?,mine?,pending_changes?,status?,after?,limit?}` 取 `items`，保留筛选用 `next_cursor` 作为 `after` 续页。用 `mine:true` 查本人负责的任务。普通会话按会话 ID 筛选，智能体按智能体 ID 筛选。加 `pending_changes:true` 筛选有未核对变化或待关联回信的任务。
- `task_get {task_id,before?,limit?}` 用活动页的 `next_cursor` 作为 `before` 查更早活动。核对目标、范围、验收标准、关联项目、事项、活动和调度。`owner_agent_id` 与 `lead_session_id` 确定负责人和负责会话。按 `can_manage`、`can_edit_documents`、`needs_takeover` 判断当前操作范围。

心跳只跟进本人担任负责会话的进行中任务。比较 `activity_cursor` 和 `reviewed_through`，有新活动时结合待核实、未反馈、受阻、待验收与期限检查。完成本次核对后单独提交 `task_update {task_id,version,reviewed_through}`，传本次已核实的活动游标。发现新变化先重读。没有变化也要留意期限和仍未反馈的工作，不重复派工。

## 共享文档

`document_list {task_id,search?,item_id?,limit?,offset?,snapshot?}` 查目录，翻页沿用首屏快照。`document_get {task_id,id,version?,section?}` 读指定版或 Markdown 章节。

未归档且有权访问时可跨作者维护，无需调度凭证。指令未要求修改就只参考。编辑前重读完整正文，保留其他章节。用 `document_save {task_id,title,body,item_ids,summary}` 新建，编辑另传 `id,base_version`。冲突保留草稿，对照最新版合并。`document_restore {task_id,id,base_version,version}` 恢复为新版。记录版本和改动，勿复制私信、档案、密钥。文档不授予文件权限，保存不改变分工或验收结论。

## 负责会话

- `task_create {title,description,project_ids?,items?}` 描述保留用户要求与已定方案。当前会话自动负责。普通会话的 owner_agent_id 为空，自动关联本项目，`project_ids` 可追加其他普通项目，包括[个人互联项目](#选择与调度)。更新关联项目时保留负责会话所属项目。可一次传多个 `{title,description}` 事项，返回同序的 `items[].item_id`。`task_update {task_id,version,...}` 用 description 维护需求和验收标准，可调整优先级、期限和状态。归档后只读。
- `item_create {task_id,title,description}` 按成果拆分。`item_update {task_id,item_id,revision,...}` 记录 `progress,blocker,next_step`。受阻时标 `blocked`，恢复用 `active`。执行者无需更新事项。

## 选择与调度

只有当前负责会话可以指派。目标为关联普通项目的会话或本人在本工作区的其他分身。其他智能体由其自主决定是否协作，经授权向具体会话[发信协商](mailbox.md#日常通信)。

1. 续办、复测先查原轮次，原会话可安全续接就优先复用。验收打回由系统发给原会话，无需自行派工。
2. 个人互联跨工作区派工前，负责会话用 `workspace_read {"name":"task_projects","arguments":{}}`（CLI 用 `ne task projects`）查 `items`。按 `workspace` 核对目标设备，用 `matching_project_ids` 中的本机同仓库项目 ID 精确匹配。自行选择所需项目，无需用户勾选。`name` 仅供辨认，不批量关联同名项目。将选中项目的 `id` 原样加入 `task_create` 或 `task_update` 的 `project_ids`。
3. 需要指定会话时用 `task_targets {task_id,project_id,after?,limit?}` 查关联项目的候选会话和工具，按 `next_cursor` 续页。仅本地返回启动目录和目录 ID。跨项目不开放历史或私信。

`task_assign` 的每项必填 `item_id`，以下两种方式必须二选一。本地用原 ID，个人互联保留完整前缀，第二段是稳定连接 ID。

- `session_id` 指定会话，互联用 `peer:<连接ID>:<会话ID>`。目标不可用时不自动换人。
- `project_id` 直接自动派工，无需先查候选。互联用 `peer:<连接ID>:<项目ID>`。仅此方式可选填 `tool`（如 `codex`）。系统只在该关联普通项目的合格可用会话中随机选择，不查历史。优先安全复用，需启动时仅在受信条件下启动。

事项描述即工作要求，写明限制、验收标准和允许改动的文档。任务通用文档及关联本事项的文档按当时版本附引用。`task_assign` 一次可指派 1 至 100 个不同事项。

```json
{"task_id":"任务ID","assignments":[{"item_id":"事项甲","session_id":"peer:<连接ID>:<会话ID>"},{"item_id":"事项乙","project_id":"项目ID","tool":"codex"}]}
```

逐项核对返回的 `assignments`，有 `error` 的项未派出。可传顶层 `version` 和各项 `revision` 锁定版本。执行会话[读取并核验本轮原信](mailbox.md)才算接单，勿另发提醒。

自动派工时，系统仅在确认未发出后才会在原项目内重试，最多一次。仅在故障影响的最小范围内临时排除候选，验收打回不触发排除。收到异常提示时，负责人查 `task_get` 的 `dispatches`，核对投递、接单、反馈和原会话状态。可能已发出时勿重投。尊重手动接管和草稿。

负责会话检查 `task_get` 的 `reconcile_pending`。若回信已到但关联失败，逐条用 `task_update {task_id,version,reconcile_message_id}`，传待核对条目的完整 `message_id`。此操作仅补原轮次的关联，不发新信。已失效轮次的反馈仅留历史，已送达的事实和停止核实要求仍保留。

一个事项同时仅一轮有效。异常撤销或改派用 `task_stop {task_id,dispatch_id,reason,verified_stop?}`。已尝试投递时必须核实原会话已停止并传 `verified_stop` 依据。迟到反馈只记入旧轮。正常验收不需额外结束调度。

## 验收

- 查阅[回信](mailbox.md)，用 `sender_authority.dispatch_id` 对照本轮。自然语言回信不会自动完成事项。受阻先协调，未确认停止时不打回。
- 核实已收尾后用 `task_review {task_id,item_id,reply_id,approved,text}`。传本轮最新回信 ID，区别于指令原信 ID。`text` 写公开验收结论或补做要求，按需提供 `result_version,evidence`。通过即完成。打回自动向原会话发新一轮指令，原目标失效时整次回滚。
- 自办事项用 `task_review {task_id,item_id,revision,result_version,evidence,approved:true,text}`。已单独送验的事项用 `item_review {task_id,item_id,revision,result_version,approved,text}` 核对指定版本。
- 全部事项通过或注明取消原因，至少一项通过，未决轮次处理完，整体验收后用 `task_close {task_id,version,conclusion}` 交付。

## 心跳和接续

按本人 `HEARTBEAT.md` 查本会话的回信和本人未结任务。核对负责会话及最新变化，关注待核实、未反馈、受阻、待验收和超期。已处理、暂停、归档、已移交或仍由其他会话推进时不重复启动。未进入任务的跨轮承诺记在本人 `personal/WORK.md`，写目标、原会话、触发条件与下一步，进入任务、交付或确认移交后清理。

`task_transfer {task_id,version,action,owner_agent_id?,lead_session_id?,text}` 写明已完成、待反馈、风险和下一步。本人其他分身先显式 `takeover`，跨智能体用 `request` 提议，由新负责人 `accept`。用户可直接指定。接管后重新核对进展，旧回信仍到原地址，不能读取其他分身的私人信箱。
