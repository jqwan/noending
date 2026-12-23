# 交接与接续

- 先核实在途工作和新负责会话 ID。目标须是本工作区内另一条有效会话，普通项目会话接手前须已关联其项目。
- 当前负责会话用 `task_transfer {task_id,version,lead_session_id,text}` 直接交接。`lead_session_id` 填新会话，`text` 写已完成、待反馈、风险和下一步。说明会留在任务活动里，不写入私信或密钥。用户也可在桌面直接指定。
- 成功即转移管理权，系统自动发送一封交接信。原会话停止管理，无须再发信。结果不明用 `request_get {id}` 核对原请求的 `task_id,lead_session_id,version,handoff_sent`。
- 收到交接信后用 `session_identity {}` 和 `task_get {task_id}` 核实当前会话是 `lead_session_id`、`can_manage` 为真且 `status` 为 `active` 后再按最新进展接续，无需确认接手。已转交他人或无法核验时停下。旧信回复仍到原地址，不读取原会话私信。未确认原工作停止时不重派。
