# 确认你在哪个项目、哪段对话

当前项目使用调用方实际绝对工作目录，通过 `ne project resolve --path PATH` / `project_resolve {path}` 定位；不要使用 MCP 服务自身的启动目录，不按项目名称猜测。未登记时保留未登记事实，不为查询自动注册。

## 本次对话的身份

先核对访问入口的 Home，需要自身身份时按以下顺序获取：

1. 通过当前运行工具的执行入口运行 `ne session identity`，使用返回的 `data.session_id`。通过 NoEnding 授权的桌面应用可直接调用当前宿主的 `session_identity {}`。无需自行读取环境变量或筛选终端列表。
2. 返回 `terminal_context_missing`，或只有 MCP 而无执行工具时，使用宿主明确提供的当前原生会话 ID，调用 `ne session resolve --tool TOOL --native-id NATIVE_ID` / `session_resolve {tool,native_id}`，使用返回的 `id`。该查询只做精确转换，不扫描、不自动同步；未命中先核对 Home。
3. 仍无法定位时，请用户提供“自己在 NoEnding 中对应的会话 ID”。用 `ne session show ID` / `object_get {kind:"session",id:ID}` 核对记录。会话 ID 可用于查询和指定收件方。使用自己的信箱或任命委托时，NoEnding 还会验证实际调用会话。

`sender_unbound` 表示内嵌终端尚未绑定，等待摄入后重试；`desktop_unavailable` 表示同一 Home 的桌面控制不可用，`sender_unavailable` 表示来源终端已失效。这些错误不能通过手工指定其他会话来绕过。

`session identity` 必须由当前会话自行执行，共享 MCP 服务的环境不能代表调用会话。宿主身份也必须明确属于当前调用方，例如 Codex 的 `CODEX_THREAD_ID`，或 zcode 当前上下文中的 `session_<id>`；不假定所有宿主都提供同样的信息。

身份仍未知时，只暂停发信、标记自身信箱、参加协作等依赖自身身份的操作，其他已授权工作继续。不按目录、标题、最近活动或对话相似度猜测，不扫描历史日志推断身份。
