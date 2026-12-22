# 使用 CLI

用 [access.json](access.json) 的 `cli` 绝对入口代替 `ne`，为空时用已安装的 `ne` 核对 Home。独立 shell 不继承会话身份。通过 `ne session identity` 和 `ne session permissions` 核验，失败即停。

- `ne task list --mine` 查当前会话负责的任务，`ne task list --project ID` 查关联任务，`ne task show TASK_ID` 看详情。
- `ne task projects` 查个人互联设备与项目。`ne task targets TASK_ID` 查本机可指定的会话，可加 `--project PROJECT_ID` 筛项目，或加 `--workspace LINK_ID` 查对端。
- `ne task create`、`ne task update|assign|review|stop|transfer|close TASK_ID`、`ne task item create|update TASK_ID`。每次选一个操作，`--input JSON` 或 `--file FILE` 传参数，已传路径参数的 `task_id` 省略。
- `ne wake pull` 查收，`ne mailbox read --message-id ID` 查原信，`ne mailbox reply --reply-to ID [--kind review|blocked] --message TEXT` 回复。长信用 `--file FILE`。
- 写操作另传 `--request-id ID`。断线先 `ne request show ID`，重试用原号原参。具体参数逐级查 `--help`。
