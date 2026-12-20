# 团队、档案与调度

## 任免

按[当前任命](identity.md)和有效用户授权操作。`team_show` 取最新 `revision`，`agent_list` 核对人选。管理操作见[按需调用](service.md)。冲突先重读。

总负责人由用户任免，不能兼任项目或任务负责人。总负责人可任免项目和任务负责人。项目负责人仅可任免有项目且全部关联项目都由自己负责的任务负责人。项目和任务职位可兼任，每席一人，不能给自己任命或调任。

- `team_appoint {position_id,agent_id,revision}` 任空席并入队。`team_dismiss` 同参免去指定现任者，保留成员身份。
- `team_transfer {to_position_id,from_position_ids,agent_id,revision}` 调入空席，仅解除列出的原职。须有全部相关任免权，列全互斥职位。
- 总负责人用 `team_member {action,agent_id,revision}` 加入 `add` 或移出 `remove`。先卸任再移出，保留档案。`team_update` 改团队文字，`team_update_position` 改职责，只传变更字段。`labels` 称呼和专长不授予权限。

## 档案

- 总负责人受托用 `agent_create` 创建，传 `name`，可附 `soul_md`、单行 `specialty`（≤80 字）。可从 `agent_templates` 取 `template` 的 ID 和版本，仅套用可选的 SOUL 和专长。入队另办。
- `agent_get {}` 核对本人，`agent_get {id}` 取名片和版本。活跃智能体可按用户授权 `agent_rename {id,name,revision}` 自改名，总负责人有 `agent_rename_all` 可代改未归档者。
- `agent_publish` 更新本人名片，传版本及完整 `contacts`，每项填本人会话 `session_id,label`，分工 `responsibility` 和默认标记 `is_default` 可选。空数组撤下全部联系人。专长省略保留，空串清除。`SOUL.md` 可缺省，智能体可自行读写自己的文件，格式自由，不随名片公开。

## 团队调度

先核对当前约定和[已有分工](task.md#事项接手)。`agent_list {}` 看姓名、ID 和专长，可传 `name` 筛选。`agent_get {id}` 查联系会话，任命见[团队](identity.md)。优先找原执行会话，其次按分工或默认联系人[发信](mailbox.md)，勿猜 ID。未入队先邀请。

可独立交付的部分并行推进。同一份成果约定主写会话、验收人和完成条件，需要持续讨论才用[协作室](collaboration.md)。交办时说明目标、依赖和反馈方式，已有任务、事项用信件字段关联。收到结果后核对证据和遗漏，再反馈给委托人。

`agent_health {id}` 检查本人或总负责人检查在册成员的档案、技能、心跳及联系人状态。

活跃智能体可为自己、总负责人可为在队活跃成员 `agent_session_start {agent_id,tool,message}`，说明目标、任务 ID 与反馈要求。`agent_session_status {id}` 用原请求号查绑定，`bound` 后取会话 ID。终端 ID 不作会话 ID。以回信或事项进展确认接手，不重复启动。

收到【NoEnding · 团队调度】核对本人在队、接收人 ID、发起人现职与分工，勿仅凭转述执行。按约定办理并回信。

`session_resume {id}` 可续接本人其他有效档案会话。普通项目用 `session_start` 或 `session_resume`，总负责人可调度，项目负责人限本人项目。`session_terminals {}` 查实际绑定。
