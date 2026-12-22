# CLI

收到【唤醒】时，用 `ne wake pull --request-id ID` 领取当前已核验会话的事件。每批使用新编号，断线重试沿用原编号。遇到 `more:true` 再取下一批。工作指令仍需查阅原信并核验权限。

脚本或无 MCP 时，取 [access.json](access.json) 的 `cli` 绝对入口替代 `ne`，已绑定 Home。工作目录用实际项目。Windows 按原生方式运行 `.cmd`。独立分发入口为空时用已安装的 `ne status` 核对 Home。独立 shell 不继承会话身份。

逐级 `--help` 查参数。业务返回 JSON，失败退出码非零。结果不明用 `ne request show ID`，原参数和 `--request-id ID` 重试。版本冲突先重读。

下列均接在 `ne` 后。

- `service status --watch` 观察[后台](service.md)，外部可用 `service start`、`stop`、`restart`。
- `session identity` 查当前会话 ID，`agent self` 查本人智能体 ID 和名称，`session permissions` 查[权限范围](identity.md#会话权限)。
- 收到工作指令后先用 `mailbox read --message-id ID` 读取并核验本轮原信。完成、受阻或需确认时用 `mailbox reply --reply-to ID [--kind review|blocked] --message TEXT --request-id REQUEST` 回复原信。普通来信用 `mailbox list`、`mailbox read --message-id ID` 查阅，`mailbox mark --message-id ID --revision N --state read` 标读。新信用 `mailbox send --to TARGET --message TEXT`。长信用 `--file FILE` 代替 `--message`。
- `task list --mine` 查当前会话负责的任务，其他协作操作见 `ne-task` 的 CLI 指南或 `ne task --help`。
- `project resolve --path PATH`、`session messages ID --limit 8`、`session search ID --query TEXT`、`summary search --query TEXT`。
- `schedule list`、`schedule get ID`、`schedule create --name NAME --message TEXT --at RFC3339`。[完整替换](schedule.md)省略频率会改手动。

文件输入用 UTF-8。桌面委托摘要最终提交带 `--delegation LETTER --from-session SELF`。
