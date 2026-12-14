# 确认你在哪个项目、哪段对话

用调用方实际工作目录的绝对路径执行 `ne project resolve --path PATH` / `project_resolve {path}`。不要用 MCP 服务的启动目录或同名项目代替。未登记时保留未登记事实，不为查询自动注册。

## 本次对话的身份

先按[接入规则](access.md)核对 Home。查询当前身份时，从响应的 `data.session_id` 取得 NoEnding 会话 ID。

| 当前入口 | 如何核验 |
| --- | --- |
| NoEnding 内嵌终端 | 使用 `ne session identity` 或内嵌 MCP 的 `session_identity {}`。终端使用自身凭证，无需另开桌面应用。 |
| 已接入的桌面应用 | 在目标会话内使用受管连接器的 `session_identity {}`。DeepSeek Harness 使用 `noending_session_identity {}`，直接读取 `session_id`。 |
| macOS 或 Windows 系统终端中的 Codex 或 Antigravity CLI | 已接入后照常运行 `codex` 或 `agy`，在根会话内通过受管 MCP 调用 `session_identity {}`。外部 Claude Code 和 Pi 需要会话权限时，改用 NoEnding 内嵌终端。 |

同一 Home 中，同一工具的同一条可核验原生会话跨入口沿用同一个 NoEnding ID。切换会话后重新核验。独立 shell 中的 `ne` 无法继承宿主会话身份。工作目录、环境变量、用户提供的 ID 都不能证明调用者身份。

已核验身份后，可用 `ne session resolve --tool TOOL --native-id NATIVE_ID` 或 `session_resolve {tool,native_id}` 把可见记录的原生 ID 转为 NoEnding ID。返回的 `data.id` 可用作查询目标或收件人。

## 核验失败时

受管连接器核验身份时会尝试唤醒后台。外部 Codex 只有通用脚本调用记录、无法核对本次函数与参数时，会拒绝核验。可用内嵌终端或支持原生函数调用的宿主。

- ChatGPT 的 `/mcp` 显示宿主连接和登录状态。本地连接显示「不支持身份验证」时，仍用 `session_identity` 核实本次会话，权限以 `session_permissions` 为准。
- 已通过核验但缺少工具时，先在原连接[查询新增工具](access.md#新增工具)。单独运行 `ne` 不会继承当前聊天身份，重启 NoEnding 后台也不会刷新宿主的工具列表。
- `sender_unbound` 表示内嵌终端仍待绑定，`sender_unavailable` 表示来源终端已失效。`desktop_unavailable` 时先查[后台状态](access.md#后台管理)。
- 「运行工具 → 桌面会话授权」的「已支持」只表示具备接入能力，「已连接」表示已核验应用，仍须逐次核验会话。首次接入可从 NoEnding 的「在桌面应用中继续」打开。Windows 还需核对签名和会话组件，外部 CLI 的身份核验与桌面连接状态分开。
- 遇到身份不符或已撤权，停止涉及该身份的操作。不要借用其他会话、换用较弱的凭证或扩大文件权限。
