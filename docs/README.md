# 文档索引

正式文档只保留需要长期维护、随代码提交的说明与约定。临时开发材料放在已忽略的 `.tmp/docs/`，不进入提交范围。

| 目录 | 属性 | 内容 |
| --- | --- | --- |
| `guides/` | 使用与维护 | 面向用户和运行工具的操作说明、接入方式、离线维护步骤 |
| `development/` | 开发规范 | 可复用的工程约定、公共组件与实现边界 |

## 使用与维护

- [后台运行](guides/background.md)介绍关窗、登录启动、完全退出以及正式版和开发版之间的复用。
- [工作区互联](guides/workspace-links.md)介绍在电脑和手机上切换多个工作区、管理个人设备授权，以及在共享会话之间收发信。
- [插件包](guides/packages.md)介绍本地目录和市场导入、原生启停、卸载及包内资源的显示范围。
- [CLI 使用说明](guides/cli.md)：独立命令的安装、查询、编辑、同步及提取。
- [MCP 使用说明](guides/mcp.md)：stdio 服务接入、工具与请求语义。
- [会话指令](guides/session-schedules.md)：设置单次或周期提示，管理模板并查看投递结果。
- [任务空间](guides/tasks.md)介绍分工、交接、文档和验收流程。
- [任务协作室](guides/collaboration.md)：成员加入、共享消息、持续监听、在线状态及协作收尾。
- [智能体档案、团队与职位](guides/agent-roles.md)：职业专长、团队调度、任免和终端隔离。
- [NoEnding 统一技能](../src-tauri/skills/noending/SKILL.md)：按需读取[记忆检索](../src-tauri/skills/noending/references/memory.md)、[任务管理](../src-tauri/skills/noending/references/task.md)、[会话信箱](../src-tauri/skills/noending/references/mailbox.md)与[摘要提取](../src-tauri/skills/noending/references/extraction.md)，共用接入和身份说明。

## 开发约定

- 工程结构和通用开发约定见仓库根目录的 [AGENTS.md](../AGENTS.md)。
- [前端开发规范](development/frontend.md)：修改前端前必读，集中维护视觉、公共组件、布局、导航、状态及交互约定。
- [测试开发规范](development/testing.md)涵盖用例设计、回归覆盖和验证命令。
- [插件包 Windows 实机验收](development/packages-windows-test.md)列出隔离环境、各工具操作和结果核对步骤。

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
