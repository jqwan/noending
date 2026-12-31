# NoEnding 命令行

- `ne guide` 看目录，`ne guide 页名` 读单页。安装与更新见 `ne cli --help`。
- `ne status` 核对 Home 和版本，`ne runtime list` 查本机工具。
- `ne service status` 查后台，加 `--watch` 持续观察。外部可用 `ne service start`、`ne service stop` 或 `ne service restart`，内嵌只可查后台状态。
- `ne session identity` 查终端绑定，`ne session permissions` 可加 `--project ID` 或 `--task ID`。独立 shell 不继承身份，权限被拒时停止相关操作。

工作区操作用 MCP。宿主启动受管连接器，手动配置 stdio 用 `ne mcp serve`。连接故障与重启见 `service`。
