# 确认使用哪一份 NoEnding 数据

CLI 使用 [access.json](access.json) 中绑定 NoEnding Home 的绝对入口。该入口已经指定 Home，工作目录仍用调用方实际目录。Windows 按 `.cmd` 原生方式调用，正文作为参数传递。

独立分发且 access.json 的入口为空时，用已安装的 `ne` / `noending`，通过 `status` 核对 Home；也可用同一 Home 的 NoEnding MCP。MCP 的 Home 在连接期间固定，不能使用服务进程的目录或环境冒充客户端。应用移动或 Home 变更后，重新启动应用更新受管理入口。

数据查询、任务、同步与当前会话自主提取可以独立运行。终端控制、`ne agent self` / `agent_self`、智能体信箱及智能体对话的信箱需要同一 Home 的桌面端在线。档案位置和团队任命的查询见[智能体工具](agent.md)。没有可用入口时说明依赖缺失，不直接打开 SQLite。`ne --help` 与各命令 `--help` 可核对实际参数，MCP 以当前暴露的工具定义为准。

参考文档中的 `ne` 代表已确认的入口。需要查全时，按 `next_cursor` 续页并保留原筛选参数。

CLI 返回 `{schema_version:1,ok:true,data:...}`；失败为 `{schema_version:1,ok:false,error:{code,message,...}}`，退出码非零。MCP 使用相同业务回包。读取不会隐含写入。

写入超时后，用 `request show ID` 或 `request_get {id}` 核对回执与实际状态。同一操作重试沿用 `--request-id` / `request_id` 及原参数。需要 `revision` 时提交实际读到的版本，只修改必要字段，冲突后重读并融合。
