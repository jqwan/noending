# NoEnding 命令行

`ne status` 核对 Home 与版本，`ne runtime list` 查运行工具。`ne guide` 查看指南目录，`ne guide 页名` 查单页。用 `ne cli --help` 查看安装与更新选项。

`ne service status` 查后台，加 `--watch` 持续观察。外部可调用 `ne service start`、`stop` 或 `restart`，内嵌终端只可查询状态。

`ne session identity` 和 `ne session permissions` 用于诊断终端身份与权限。独立 shell 不继承会话身份。

工作区操作用 MCP。宿主启动受管连接器，手动配置 stdio 用 `ne mcp serve`。连接故障查 `service`，身份或权限被拒时停止。
