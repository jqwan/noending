# CLI

脚本或无 MCP 时，取 [access.json](access.json) 的 `cli` 绝对入口替代 `ne`，已绑定 Home。工作目录用实际项目。Windows 按原生方式运行 `.cmd`。独立分发入口为空时用已安装的 `ne status` 核对 Home。独立 shell 不继承会话身份。

逐级 `--help` 查参数。业务返回 JSON，失败退出码非零。保留筛选传 `--cursor` 续页。结果不明用 `ne request show ID`，原参数和 `--request-id ID` 重试。版本冲突先重读。

下列均接在 `ne` 后。

- `service status --watch` 观察[后台](service.md)，外部可用 `service start`、`stop`、`restart`。
- `session identity`、`session permissions`、`agent self`、`team self`、`team show` 查[身份和任命](identity.md)。
- `mailbox list` 查未读，`mailbox read --message-id ID` 核验[交办](mailbox.md)。`mailbox mark --message-id ID --revision N --state read` 标读。`mailbox send --session TARGET --message TEXT`，可改用 `--file FILE`，本地交办带 `--task ID` 及可选 `--item ID`。回复原信用 `mailbox reply --message-id ID --message TEXT`，不要指定收件人。
- `task space read TASK` 查简览，省略 TASK 查增量。读写参数分别是[任务空间](task.md)的 query 和 action，使用 `--input JSON` 或 `--file FILE`。写入用 `task space write TASK --file FILE`，重试保持请求号。
- `project resolve --path PATH`，`task list --project ID` 或 `task list --assigned`，`task show ID`，`task item list ID`，`task item note ID --item-id I --text TEXT`。
- `session messages ID --limit 8`、`session search ID --query TEXT`、`summary search --query TEXT`。
- `schedule list`、`schedule get ID`、`schedule create --name NAME --message TEXT --at RFC3339`。[完整替换](schedule.md)省略频率会改手动。

文件输入用 UTF-8。桌面委托摘要最终提交带 `--delegation LETTER --from-session SELF`。收到 `--connection … extraction` 仅用[专用连接](extraction.md#后台专用连接)。
