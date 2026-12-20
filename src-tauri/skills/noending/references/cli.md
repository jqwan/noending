# CLI 参考

适用于脚本、没有 MCP 的内嵌终端和专用后台流程。用 [access.json](access.json) 绑定本 Home 的绝对入口代替下文的 `ne`，工作目录仍用实际项目目录。Windows 按原生方式运行 `.cmd`。独立分发且入口为空时使用已安装的 `ne` 或 `noending`，先以 `ne status` 核对 Home。独立 shell 不继承宿主会话身份，不直接访问数据库。

`ne --help` 查命令组，`ne task --help` 查组内操作，`ne task item note --help` 只查一个操作。业务结果为 JSON，失败时退出码非零。保留筛选并传 `--cursor` 续页。写入结果不明用 `ne request show ID` 查询，原参数和 `--request-id ID` 一起重试。版本冲突先重读。

| 用途 | 常用命令 |
| --- | --- |
| 后台 | `ne service status --watch` 持续观察，外部终端可用 `start`、`stop`、`restart`，遵守[后台管理](access.md#后台管理) |
| 身份 | `ne session identity`、`ne session permissions`、`ne agent self`、`ne team self`、`ne team show` |
| 信箱 | `ne mailbox list` 查未读信头，`ne mailbox read --message-id ID` 查正文与交办范围，`ne mailbox mark --message-id ID --revision N --state read` 标读 |
| 发信 | `ne mailbox send --session TARGET --message TEXT`，长文改用 `--file FILE`，本地交办可带 `--task ID` 和 `--item ID` |
| 等待 | `ne mailbox wait --timeout SECONDS`、`ne room wait ROOM --run RUN --timeout SECONDS`。按约定时限停止 |
| 任务 | `ne project resolve --path PATH`、`ne task list --project ID` 或 `ne task list --assigned`、`ne task show ID`、`ne task item list ID`、`ne task item note ID --item-id I --text TEXT` |
| 历史 | `ne session messages ID --limit 8`、`ne session search ID --query TEXT`、`ne session summary ID`、`ne summary search --query TEXT` |
| 统计 | `ne session count`、`ne project count`、`ne task count`，不要带分页参数 |
| 本会话指令 | `ne schedule list`、`ne schedule get ID`、`ne schedule create --name NAME --message TEXT --at RFC3339`，按[指令规则](product.md#本会话指令)核对时间和版本 |
| 团队 | `ne team add-member ID --revision REV`、`ne team remove-member ID --revision REV`，任免与调度按[团队权限](agent.md)执行 |

档案、事项、指令需要文件输入时用 UTF-8 JSON。指令创建和替换可用 `--file FILE` 提供完整定义，或用 `--frequency` 提供频率对象。更新时省略频率会改成手动。桌面委托的摘要最终提交加 `--delegation LETTER --from-session SELF`。收到 `--connection … extraction` 前缀时仅使用[后台专用协议](extraction-protocol.md#后台专用连接)。
