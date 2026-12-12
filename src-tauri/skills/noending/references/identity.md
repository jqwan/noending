# 确认你在哪个项目、哪段对话

当前项目使用调用方实际绝对工作目录，通过 `ne project resolve --path PATH` / `project_resolve {path}` 定位；不要使用 MCP 服务自身的启动目录，不按项目名称猜测。未登记时保留未登记事实，不为查询自动注册。

## 本次对话的身份

先核对访问入口的 Home，需要自身身份时按以下顺序获取：

1. 内嵌终端运行 `ne session identity`，从 `data.session_id` 取得本会话的 NoEnding ID。桌面会话和 macOS 系统终端中已接入的 Codex 或 agy 根会话通过受管 MCP 的 `session_identity {}` 核验身份。独立 shell 中的 `ne` 无法继承该身份。受管连接器可按需唤醒同一 Home 的后台，核验失败时检查后台状态和连接器版本。
2. 已有受信身份时，可用 `ne session resolve --tool TOOL --native-id NATIVE_ID` 或 `session_resolve {tool,native_id}` 把可见记录的原生 ID 转为 NoEnding ID。用户提供的 NoEnding ID 也可指定查询目标或收件人。调用者始终由 NoEnding 核验。
3. `sender_unbound` 表示等待内嵌终端绑定，`service_stopped` 表示后台未运行，`desktop_unavailable` 表示当前无法联系核验服务，`sender_unavailable` 表示来源终端已失效。外部会话缺少连接时检查对应运行工具的桌面授权和数据目录。macOS 确认应用已加载受管连接器，Windows 从 NoEnding 的「在桌面应用中继续」打开。只需要产品帮助时仍可用 `ne --help`、`ne status`、`ne runtime list`。
