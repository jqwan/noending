# 确认使用哪一份 NoEnding 数据

CLI 使用 [access.json](access.json) 中绑定 NoEnding Home 的绝对入口。该入口已经指定 Home，工作目录仍用调用方实际目录。Windows 按 `.cmd` 原生方式调用，正文作为参数传递。下文的 `ne` 代表已确认的入口。

独立分发且入口为空时，用已安装的 `ne` / `noending`，也可使用同一 Home 的 NoEnding MCP。MCP 的 Home 在连接期间固定。应用移动或 Home 变更后，重新打开应用，刷新受管连接并核对 Home。没有可用入口时说明依赖缺失，不直接打开 SQLite。

| 要确认的事 | CLI | MCP |
| --- | --- | --- |
| 接入的 Home、工具版本和能力 | `ne status` | `status {}` |
| 后台是否运行、运行的是哪个构建 | `ne service status` | `service_status {}` |
| 本机能否找到运行工具 | `ne runtime list` | `runtime_list {}` |
| 当前调用者的会话 ID | 内嵌终端用 `ne session identity` | `session_identity {}` |

前三项可在核验会话前查询。身份核验按[当前入口](identity.md)选择工具。受管外部会话核验身份或调用业务工具时会尝试静默启动后台，完全退出后也可立即唤醒。原生 `tools/list`、查状态和运行工具探测不会唤醒。工作区数据、公开名片和业务写入需要同一 Home 的后台逐次核验会话。目录登记、来源与同步、提取配置、项目与会话的归档和恢复、永久删除由用户在界面操作。任务归档和恢复按[任务管理权限](task.md#创建与编辑)办理。实际参数以 `ne --help`、各命令 `--help` 或当前 MCP 工具定义为准。

## 后台管理

先用 `ne service status` 或 `service_status {}` 核对 `data.home` 和 `data.state`。

- `running` 时即使 `window_open=false`，后台也在工作。查看 `terminals` 和 `busy_reason` 判断能否重启。核对实际构建用 `development`、`version`、`build_id`，核对是否换了进程用 `instance_id`。
- `stopped` 表示后台已停止。独立 CLI 的普通业务请求不会唤起后台，已接入的外部会话可通过受管连接器唤醒。遇到 `starting`、`stopping` 或 `unresponsive` 时稍后复查。需要持续观察时，CLI 可用 `ne service status --watch`，按 Ctrl+C 结束。

可按当前任务需要，从外部终端或外部应用执行以下操作。停止或重启前，确认没有正在进行的工作和未提交的草稿。内嵌终端管理后台时只可通过 CLI 或 MCP 查状态。管理后台无需项目授权，也不会获得会话身份或档案文件访问权。

| 操作 | CLI | MCP | 行为 |
| --- | --- | --- | --- |
| 启动 | `ne service start` | `service_start {}` | 静默启动，已运行时复用原进程。 |
| 停止 | `ne service stop` | `service_stop {}` | 空闲时关闭窗口并退出后台，已停止时保持停止。 |
| 重启 | `ne service restart` | `service_restart {}` | 重启当前运行的构建，保留窗口开关状态。已停止时返回 `service_stopped`，不自动改为启动。 |

- `service_busy` 表示有内嵌终端未确认空闲，或后台正在切换。停止、重启和切换版本都会结束空闲终端。可能留有手动输入的草稿不影响空闲判断，未提交的草稿可能丢失。`terminals` 是运行总数，是否允许操作看 `busy_reason` 和命令结果。保留当前工作，向用户说明原因。本机交互式 CLI 可能提供「打开后台设置」短时链接，只定位到「设置 → 后台运行」。MCP 不返回该链接。不要用「完全退出」绕过保护。
- 后台操作不使用 `request_id`。遇到 `service_timeout` 或 `service_changed`，先在同一 Home 重查状态，避免重复重启或误停新进程。
- 缺少工具时，先查[新增工具](#新增工具)。macOS 受管连接器返回 `desktop_missing` 时，请用户手动打开对应版本的 NoEnding 重新登记主程序。独立 CLI 遇到此错误时，检查是否使用了应用随附的入口。

## 新增工具

优先用专用工具。缺少工具或旧信箱工具仍要求本人 `session` 时，在原会话用 `workspace_tools {}` 查新版后台新增的工作区工具，可能唤醒后台。用 `workspace_tools {name}` 看说明和 `arguments_schema`，按 `via` 调用 `workspace_read {name, arguments}` 或 `workspace_write {name, arguments, request_id}`。写请求编号只放在最外层。DeepSeek Harness 的三个入口带 `noending_` 前缀，目标名照抄查询结果。

身份和权限仍逐次核验。遇到权限拒绝或宿主禁用工具时停止，不改用其他入口。旧版信箱仍需本人 ID 时，用 `session_identity {}` 的 `session_id`，换会话重查。其他接口缺失时，确认新版已在本 Home 启动，再由原宿主刷新连接并复核身份。

## 业务查询与回执

CLI 返回 `{schema_version:1,ok:true,data:...}`。失败为 `{schema_version:1,ok:false,error:{code,message,...}}`，退出码非零。MCP 使用相同业务回包。列表、搜索、计数和摘要只覆盖可见对象。需要查全时按各工具的 `next_cursor` 规则续页。

业务写入超时后，用 `ne request show ID` 或 `request_get {id}` 核对回执与实际状态。同一操作重试沿用 `--request-id` / `request_id` 及原参数。需要 `revision` 时提交实际读到的版本，只修改必要字段，冲突后重读并融合。
