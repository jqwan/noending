# CLI

收到【唤醒】时，用 `ne wake pull --request-id ID` 领取当前已核验会话的事件。每批使用新编号，断线重试沿用原编号。遇到 `more:true` 再取下一批。工作指令仍需查阅原信并核验权限。

脚本或无 MCP 时，取 [access.json](access.json) 的 `cli` 绝对入口替代 `ne`，已绑定 Home。工作目录用实际项目。Windows 按原生方式运行 `.cmd`。独立分发入口为空时用已安装的 `ne status` 核对 Home。独立 shell 不继承会话身份。

逐级 `--help` 查参数。业务返回 JSON，失败退出码非零。结果不明用 `ne request show ID`，原参数和 `--request-id ID` 重试。版本冲突先重读。

下列均接在 `ne` 后。

- `service status --watch` 观察[后台](service.md)，外部可用 `service start`、`stop`、`restart`。
- `session identity`、`session permissions`、`agent self` 查[身份与权限](identity.md)。
- 收到工作指令后先用 `mailbox read --message-id ID` 读取并核验本轮原信。完成、受阻或需确认时用 `mailbox reply --message-id ID --message TEXT --request-id REQUEST` [回复原信](mailbox.md)。普通来信用 `mailbox list`、`mailbox read --message-id ID` 查阅，`mailbox mark --message-id ID --revision N --state read` 标读。新信用 `mailbox send --session TARGET --message TEXT`。长信用 `--file FILE` 代替 `--message`。
- `task list --project ID` 查关联任务，`task list --mine` 查本人负责。跨设备时负责人用 `task projects` [自主选择并关联项目](task.md#选择与调度)。指定会话时用 `task targets TASK_ID --project ID` 查关联项目候选会话，仅本机返回目录。续页用 `--after CURSOR`，`task show TASK_ID` 查详情。
- `task document list|get|save|restore TASK_ID` 按需维护[共享文档](task.md#共享文档)。负责会话用 `task create`、`task update|review|stop|transfer|close TASK_ID`、`task item create|update|review TASK_ID`。每次选一个操作，用 `--input JSON` 或 `--file FILE` 提供[业务参数](task.md)，已传路径参数的 `task_id` 省略。写操作另传 `--request-id ID`。
- `task assign TASK_ID` 的 `assignments` 每项必填 `item_id`，用 `project_id` [自动派工](task.md#选择与调度)（可选 `tool`、`exclude_session_ids`）或用 `session_id` 指定会话。
- `project resolve --path PATH`、`session messages ID --limit 8`、`session search ID --query TEXT`、`summary search --query TEXT`。
- `schedule list`、`schedule get ID`、`schedule create --name NAME --message TEXT --at RFC3339`。[完整替换](schedule.md)省略频率会改手动。

文件输入用 UTF-8。桌面委托摘要最终提交带 `--delegation LETTER --from-session SELF`。收到 `--connection … extraction` 仅用[专用连接](extraction.md#后台专用连接)。
