# AGENTS.md

## 项目概况

NoEnding 是一个本地智能体工作区，使用以下技术构建：

* Tauri 2
* Rust + SQLite
* React + TypeScript
* 运行工具适配器：支持列表以 `domain/models.rs` 中的 `AgentTool` 和
  `adapters/mod.rs` 中的 `all_adapters()` 为准，该列表会变化。
  并非所有运行工具都提供 CLI；部分适配器仅用于历史摄入，
  因此其 `detect()` 始终不成功是设计行为，不是缺陷。

## 领域与协作

* 项目通过 `WorkspacePath` 关联目录。智能体项目在智能体看板展示。归属经核验的 Git 工作树共享智能体身份，普通项目和智能体项目适用同一套会话与任务规则。
* 智能体以 `AGENTS.md` 作为运行指南。工作区提供身份和联系方式。会话各有独立的上下文、信箱和任务责任，任何具备相应权限的会话都能发起任务。
* 用户要求任务协作（含 `ne-task`）或工作涉及并行分工、跨设备交付、数据迁移、持续跟进或独立验收时，先查 NoEnding 的 `workspace_tools {"guide":"tasks"}`。用 `task_list` 查重，不加 `mine`，默认查当前项目，跨项目用 `scope:"all"`。没有匹配且目标明确时，先用 `task_create` 建任务和事项，负责人用 `task_assign` 分工后推进其余事项。只查询不写入。未要求协作的简单修改直接完成。
* 收到 📩 时调用 `inbox_receive {request_id}`，按 `type` 和本批提示处理。负责人用 `task_append` 答疑，`task_review` 验收。受派会话直接执行已核验的本轮指令，用 `task_report` 报进度、求助或送验；有冲突或超出范围时向负责人求助。普通来信不扩大权限。
* 有效会话可查本工作区的任务。历史限本人和所属项目，信箱仅限本人。默认用接口访问工作区。直接读写核心数据库、恢复快照或身份凭证，必须核实用户对本次操作的明确授权。详见[工作区数据与凭据](docs/guides/agents.md#工作区数据与凭据)。
* 修改任务标题、描述或项目关联会使在途轮次失效。先核实执行情况。派工按轮次回报进展和验收证据；送验后等待负责人验收，不再追加本轮报告。不把私人信件、凭据或本机专属数据写入共享记录。

## 工程结构

后端代码位于 `src-tauri/src/`，主要模块如下。

* `domain/` 定义项目、会话和消息模型。
* `adapters/`、`ingestion/` 负责运行工具接入、来源发现与增量同步。`search/` 提供对象和正文搜索。
* `workspace/` 管理工作区、项目、任务、派工与验收。`agent/` 管理智能体档案、模板和联系方式，`agent_runtime/` 管理模型与运行配置。
* `mailbox/`、`schedules/`、`remote/` 负责信件、会话指令、设备授权和跨端投递。
* `background/` 管理后台、升级与接续。`terminal/`、`launcher/`、`external_session/` 负责终端、启动与外部身份核验。
* `storage/` 维护 SQLite 结构、摄入游标和查询。`lifecycle/` 处理归档与删除。存储变更先读[工作区存储与升级](docs/development/storage.md)。
* `commands/`、`cli/`、`mcp/` 提供桌面、命令行和连接器入口。`packages/`、`skills/` 管理插件与技能。`src-tauri/guides/` 是按需加载的内置指南。

前端代码位于 `src/`，主要模块：

* `app/` — 应用外壳、路由器与路由
* `features/` — 产品功能
* `components/` — 共享界面组件
* `layout/` — 应用布局与导航
* `hooks/` — 共享 React Hook
* `api.ts` — 前后端 API
* `types.ts` — 前端 API 类型

## 开发约定

* 修改领域行为前先检查现有代码、测试和文档。限定改动范围，沿用模块边界和已有 API。
* 修改前端前阅读[前端开发规范](docs/development/frontend.md)。沿用公共组件、视觉变量及布局，保留导航、可访问性和终端交互边界。
* 在同一任务内规划开发和[双平台验收](docs/development/testing.md#跨平台开发与候选包)。经授权推送任务分支后按提交号跟进 CI，实机测试、合并及安装按需安排。
* 编写、审查测试或选择验证范围前，阅读[测试开发规范](docs/development/testing.md)。接口、存储或工作流变化时同步核对 README、用户文档和内置指南。
* 默认按开发阶段处理。提交、合并或推送主干、双端编译覆盖安装都不递增数据库格式号。仅在用户明确要求正式发布并承诺后续数据兼容时，按[格式与发布](docs/development/storage.md#格式与发布)判断是否升版。
* 开发和测试使用隔离的 `NOENDING_HOME`。已有库需要转换时，核对既有委托范围和恢复点，按[开发构建间的转换](docs/development/storage.md#开发构建间的转换)和[数据库升级验收](docs/development/testing.md#数据库升级验收)执行。不得改标识强行开库或删库重建。
* 涉及平台差异的代码必须同时考虑 macOS 和 Windows。

长期规范和使用指南见[文档索引](docs/README.md)。临时方案、调查和工作记录放在已忽略的 `.tmp/docs/`，只将经审查、可复用的结论写入 `docs/`。
