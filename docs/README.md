# 文档索引

[产品方向](product.md)说明长期目标、已采用的取舍与还需要验证的假设。

正式文档只保留需要长期维护、随代码提交的说明与约定。临时开发材料放在已忽略的 `.tmp/docs/`，不进入提交范围。

| 目录 | 属性 | 内容 |
| --- | --- | --- |
| `guides/` | 使用与维护 | 面向用户和运行工具的操作说明、接入方式、离线维护步骤 |
| `development/` | 开发规范 | 可复用的工程约定、公共组件与实现边界 |

## 使用与维护

- [后台运行](guides/background.md)介绍关窗、登录启动、完全退出以及正式版和开发版之间的复用。
- [工作区互联](guides/workspace-links.md)介绍在电脑和手机上切换多个工作区、管理个人设备授权，以及在共享会话之间收发信。
- [插件包](guides/packages.md)介绍本地目录和市场导入、原生启停、卸载及包内资源的显示范围。
- [CLI 使用说明](guides/cli.md)：本机安装、后台管理、工具检查和身份诊断。
- [MCP 使用说明](guides/mcp.md)：stdio 服务接入、工具与请求语义。
- [会话聊天](guides/chat.md)介绍输入、排队、运行状态、消息定位、并排查看和工作树变更。
- [会话工作台](guides/workbench.md)介绍多标签、网页、独立终端、本地应用和[画布接入](guides/panel-live.md)。
- [会话指令](guides/session-schedules.md)：设置单次或周期提示，管理模板并查看投递结果。
- [任务、调度和验收](guides/tasks.md)介绍自办、并行执行、原信反馈、移交及交付。
- [智能体档案与会话权限](guides/agents.md)介绍分身、联系方式、模板和会话权限。
- [工作区指南](../src-tauri/guides/index.md)提供身份、信箱、历史、资料库和定时指令。
- [任务协作指南](../src-tauri/guides/tasks.md)指导当前会话规划、派工、执行、验收和交接，通过官方插件按需读取。

## 开发约定

- [工作区存储与升级](development/storage.md)说明格式基线、对象归属、写入和恢复约束。
- [开发入口](../AGENTS.md)列出日常约定和按需阅读的规范。
- [MCP 开发规范](development/mcp.md)说明工具复用、参数、权限校验和按需提示。
- [前端开发规范](development/frontend.md)：修改前端前必读，集中维护视觉、公共组件、布局、导航、状态及交互约定。
- [测试开发规范](development/testing.md)说明如何选择本地验证、跨平台 CI 和候选包构建。
- [插件包 Windows 实机验收](development/packages-windows-test.md)列出隔离环境、各工具操作和结果核对步骤。

## 工程结构

后端代码位于 `src-tauri/src/`。

* `domain/` 定义项目、会话和消息模型。
* `adapters/`、`ingestion/` 负责运行工具接入、来源发现与增量同步。`search/` 提供对象和正文搜索。
* `workspace/` 管理工作区、项目、任务、派工与验收。`agent/` 管理智能体档案、模板和联系方式，`agent_runtime/` 管理模型与运行配置。
* `mailbox/`、`schedules/`、`remote/` 负责信件、会话指令、设备授权和跨端投递。
* `background/` 管理后台、升级与接续。`terminal/`、`launcher/`、`external_session/` 负责终端、启动与外部身份核验。
* `storage/` 维护 SQLite 结构、摄入游标和查询。`lifecycle/` 处理归档与删除。存储变更先读[工作区存储与升级](development/storage.md)。
* `commands/`、`cli/`、`mcp/` 提供桌面、命令行和连接器入口。`packages/`、`skills/` 管理插件与技能。`src-tauri/guides/` 是按需加载的内置指南。

运行工具以 `domain/models.rs` 的 `AgentTool` 和 `adapters/mod.rs` 的 `all_adapters()` 为准。仅用于历史摄入的适配器可能没有 CLI，`detect()` 返回失败符合预期。

前端代码位于 `src/`。

* `app/` — 应用外壳、路由器与路由
* `features/` — 产品功能
* `components/` — 共享界面组件
* `layout/` — 应用布局与导航
* `hooks/` — 共享 React Hook
* `api.ts` — 前后端 API
* `types.ts` — 前端 API 类型

## 临时开发材料（不提交）

`.tmp/docs/` 用于本机开发过程中的方案草稿、调查原稿、排查笔记、实测报告和专项实施记录，不作为当前功能或开发规范。

调查中确有长期复用价值的格式、接口和设计结论，应核实并整理后再写入正式文档，不直接提交整份采样过程或本机统计。一次性迁移工具及其说明完成使用后删除，不作为长期文档归档。

## 维护方式

- 判断是否提交，看其是否需要长期维护和复用；不因为文件是 Markdown 或位于文档目录就默认提交。
- 正式文档按用途放入 `docs/` 对应目录，在此索引登记并随实现更新。一个主题保留一个主要入口。
- 正式 `docs/` 正常受版本控制，不使用整个目录的忽略规则或单文件白名单；临时材料通过放入 `.tmp/docs/` 区分。
- 调查和历史材料标注日期或适用版本，不将旧方案中的“必须”当成当前规则。
- 临时日志、测试产物和原始样本同样放在 `.tmp/`，不放入正式文档目录。
- 移动文档时同步修正仓库链接及代码中的 `include_str!` 等引用。CLI 手册在 `guides/cli.md`，与 CLI 和 MCP 的实际接口保持一致。
