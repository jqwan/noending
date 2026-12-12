# 确认使用哪一份 NoEnding 数据

CLI 使用 [access.json](access.json) 中绑定 NoEnding Home 的绝对入口。该入口已经指定 Home，工作目录仍用调用方实际目录。Windows 按 `.cmd` 原生方式调用，正文作为参数传递。

独立分发且 access.json 的入口为空时，用已安装的 `ne` / `noending`，通过 `status` 核对 Home；也可用同一 Home 的 NoEnding MCP。MCP 的 Home 在连接期间固定，不能使用服务进程的目录或环境冒充客户端。应用移动或 Home 变更后，重新启动应用更新受管理入口。

帮助、接入状态和运行工具基础信息可直接查看。工作区数据、公开名片和写入操作需要同一 Home 的桌面端核验当前会话。列表、搜索、计数和摘要只覆盖可见对象。目录登记、来源与同步、提取配置、归档和永久删除由用户在界面操作。档案位置和团队任命的查询见[智能体工具](agent.md)。没有可用入口时说明依赖缺失，不直接打开 SQLite。`ne --help` 与各命令 `--help` 可核对实际参数，MCP 以当前暴露的工具定义为准。

用 `ne service status` 或 `service_status` 确认后台进程。受管外部会话查信或核验身份时可自动启动同一工作区的后台。列工具和查询后台状态不会触发启动。仅在用户明确要求时，从外部使用 `ne service start`、`stop`、`restart` 或对应的 `service_start`、`service_stop`、`service_restart`。内嵌终端只能查询状态。遇到 `service_busy` 时保留运行中的终端，告诉用户可在「设置 → 后台运行」查看。后台管理不会授予会话身份或访问项目的权限。

参考文档中的 `ne` 代表已确认的入口。需要查全时，按 `next_cursor` 续页并保留原筛选参数。

CLI 返回 `{schema_version:1,ok:true,data:...}`；失败为 `{schema_version:1,ok:false,error:{code,message,...}}`，退出码非零。MCP 使用相同业务回包。读取不会隐含写入。

写入超时后，用 `request show ID` 或 `request_get {id}` 核对回执与实际状态。同一操作重试沿用 `--request-id` / `request_id` 及原参数。需要 `revision` 时提交实际读到的版本，只修改必要字段，冲突后重读并融合。
