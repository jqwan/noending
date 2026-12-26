# 测试开发规范

## 测试设计

* 新增前先找现有覆盖，明确用例要捕获的回归。优先扩展已有用例，将同一流程中连续发生的状态变化放在一起验证。
  审查旧测试时按能捕获的回归合并等价用例。保留有独立风险的边界，例如启用和禁用、不同平台、不同协议。
* 在能直接复现行为的层级验证规则。底层已覆盖行为细节时，页面及集成测试聚焦实际接入和用户操作。
  CLI、MCP、IPC 或系统行为有独立契约时，在对应边界验证。
* 测试名称写清要验证的行为，每条断言都应支持该结论。使用独立确定的预期结果，并确认触发条件实际发生。
  例如验证迟到响应时，主动释放旧请求，并确认响应中的其他更新已生效。否定断言应有对应的肯定验证。
* 界面测试通过角色、可访问名称和可见状态验证行为。持久化通过重新挂载或重新打开验证。
  文案、图标和布局只在影响含义、导航或操作时断言。调用次数、写入次数及存储细节只在它们本身属于契约时断言。
* 隔离模拟对象、缓存和持久化数据。依赖真实运行工具、历史数据或特定系统的测试，说明运行命令、前置条件和补足的覆盖。
  条件不足时明确报告未运行。绑定个人机器配置的一次性验证放入临时记录。

## 验证要求

验证范围应与改动匹配，不要每轮对话或每次提交都运行全量测试。

| 改动范围 | 验证要求 |
| --- | --- |
| 仅文档 | 运行 `git diff --check` |
| 文案、样式、布局 | 检查受影响的界面。涉及 TS/TSX 时运行 `pnpm exec tsc --noEmit` |
| 前端行为 | 运行 `pnpm exec tsc --noEmit` 和 `pnpm test <path>` |
| Rust | 在 `src-tauri` 下运行 `cargo fmt --check`、`cargo check` 和 `cargo test <name>` 或 `cargo test --test <suite>` |
| 数据库结构、存储、摄入 | 补充或扩展回归测试，检查调用方。涉及格式或转换时按[数据库升级验收](#数据库升级验收)执行 |
| 构建、导入、资源、配置 | 构建受影响的部分。依赖变更时重新安装依赖，并对受影响的一侧执行全量测试和构建 |

定向测试需核对实际执行的文件、用例数和退出状态。禁止使用 `pnpm test -- --run <path>`，它可能运行整个套件。Rust 匹配零项也可能返回成功。需要截取日志时先重定向到文件，保留原命令的退出状态。

重大重构、广泛改动、阶段验收、正式发布准备或用户明确要求时，在最终代码上完整验证。

* 后端在 `src-tauri` 下运行 `cargo fmt --check`、`cargo check --all-targets`、`cargo test --locked --all-targets --no-fail-fast`。Windows 内嵌终端按[运行环境](#windows-回归环境)选用受限测试集。
* 前端在仓库根目录运行 `pnpm test` 和 `pnpm build`。仅在依赖、锁文件变化或依赖缺失时运行 `pnpm install --frozen-lockfile`。

可复用未受影响部分已通过的检查。小幅调整后复测受影响部分，涉及前端类型时重跑类型检查。全量测试中断后，仅重跑失败目标不能证明后续目标已通过。报告实际通过、失败、跳过及未覆盖的范围。

API 契约变更要验证调用双方，平台差异要检查 macOS 和 Windows。远程 CI 需获得授权。

## 数据库升级验收

按[格式与发布](storage.md#格式与发布)选择验证范围。使用隔离的 `NOENDING_HOME` 和合成数据，禁止用真实工作区试验。人工演练放在 `.tmp/`，自动化用例可使用自行清理的临时目录。只清理确认可丢弃的样本。

| 验收场景 | 通过条件 |
| --- | --- |
| 开发库转换 | 按[开发构建间的转换](storage.md#开发构建间的转换)生成方案。空库演练后，确认候选包包含本次方案，用非空合成旧库验证。格式号不变，指纹匹配目标，重开不重复转换。独立新增表时还应验证错误表名、混合变更和额外对象均被拒绝，建表后校验失败时事务回滚。退役摘要时分别验证已有想法保留、缺少想法表时补建，并检查旧系统委托不再提醒、正常信件不变、原文顺序和全文搜索正确，校验失败后数据和结构一起回滚 |
| 事项精简 | 用含自办事项、派工轮次和交付结论的旧开发库验证转换。旧信原文不变，二次打开不重复转换，校验失败时旧字段和触发器一并恢复。新派工验证标题快照、原文、跨端接收及退回补做 |
| 普通打开与拒绝路径 | 桌面、CLI 和 MCP 均能打开匹配的库。需转换但缺少方案、指纹或实际结构不符、基线不同、版本过新时，拒绝打开并保留原库。试启动缺库不得建空库 |
| 数据与结构 | 比对[需保留的数据](storage.md#数据归属)，核对原文、身份、指令配置和触发状态。表、索引、视图、触发器应与全新目标库一致。完整性、外键和 FTS 一致性检查通过 |
| 交接与回滚 | 验证快照包含 WAL 中已提交但尚未写回主库的数据。覆盖并发打开、转换中断和事务提交后试启动失败。验证旧程序与旧库能成对恢复并重开。已确认交接、备份损坏或仍有写入者时不得强制回滚 |
| 正式格式升级 | 从每个受支持的历史格式逐版升级到目标，验证所有步骤、重开、故障恢复及较新版本拒绝。开发样本不能替代正式样本 |

在 `src-tauri` 下按改动选择定向回归。下列命令覆盖开库、内嵌环境下的内存演练、非空数据转换和升级恢复点。

```sh
cargo test --locked --test schema_test
cargo test --locked --test cli_test schema_rehearsal
cargo test --locked --lib storage::schema::development::tests
cargo test --locked --lib background::upgrade::database::tests
```

本机已核验会话通过 MCP `upgrade_install` 实测交接；内嵌发起者核对接续，外部发起者在原宿主查信，不由内嵌终端接管。保留会话环境，禁止移除凭证、改用其他 Home 或直接运行升级助手。以下握手测试仅供应用外回归。

验证升级助手握手时，从应用外将 `NOENDING_TEST_UPGRADE_EXE` 指向候选桌面主程序，在 `src-tauri` 下运行 `cargo test --locked --lib staged_program_replies_ready_and_cancels_before_replacement -- --ignored`。该用例在换包前取消交接，不能代替带数据的升级演练。

双端覆盖安装前核对源码、两端实际源库和候选包，确认[恢复点](storage.md#备份与回滚)可用。安装后分别核对运行构建号、数据库格式和目标指纹、原文、授权及跨端投递。涉及连接器路径变更时，分别验证升级前已运行的连接器和新启动的连接器能核验原会话身份并查信。

## 连接协议跨版本回归

将 `NOENDING_TEST_V1_NE` 指向可信的旧版协议 1 可执行文件，在 `src-tauri` 下运行 `cargo test --locked --test mcp_test v1_connector_uses_current_scoped_tools_without_reloading -- --ignored`。使用隔离工作区，在同一个旧 MCP 进程内验证新版目录、创建和读取任务、重复请求、已移除操作及身份拒绝。宿主进程交接另按平台验证。

## macOS 连接器升级回归

在 `src-tauri` 下运行 `cargo test --locked --test mcp_test managed_connector_wakes_once_after_quit_and_still_requires_host_identity -- --ignored`，在临时用户目录核对新连接器的路径、并发唤醒和未核验调用拒绝。按 README 构建并签名后，再运行 `python3 scripts/test_install_macos.py` 检查安装交接。

## Windows 回归环境

在 `src-tauri` 使用隔离的 `NOENDING_HOME`。先运行 `cargo fmt --check` 和 `cargo check --locked --all-targets`。按测试宿主选择一条命令。

| 运行环境 | 命令 |
| --- | --- |
| NoEnding 受限内嵌终端 | `cargo test --locked --all-targets --features embedded-tests --no-fail-fast` |
| 应用外普通 Windows 桌面和 CI | `cargo test --locked --all-targets --no-fail-fast` |

`embedded-tests` 仅用于受限环境回归，正式构建、桌面全量和 CI 都不启用。测试按依赖显式标记跳过，原因随结果列出。桌面全量默认覆盖目录联接、硬链接、受限令牌创建、注册表、Restart Manager、TCP 连接归属和模拟终端 RPC 宿主。模拟宿主要能在首个命名管道仍打开时创建同名第二实例，受限进程仅能连上已有宿主时无法验证这一点。

内嵌回归保留首次保存、防覆盖、项目浏览、重连、进程回收、托管提醒及任务往来。独立 MCP 进程在上报方验证临时进度，桌面全量另验两个客户端经同一宿主共享进度。模拟终端需同时提供输入就绪和工具空闲事件，保留状态未知时禁止自动输入的检查。

报告时区分内嵌与桌面结果。遇到失败先核对首个系统调用或断言，不能按错误码统一跳过，也不要为跑测试放宽终端权限。没有普通桌面结果时注明未验范围。

## Windows 终端信任与文件隔离

日常定向回归可用 `cargo test --locked --lib -- terminal::directory_confirmation:: terminal::windows_acl::trust:: terminal::isolation::scope_tests::`，覆盖目录信任、工具启动参数、访问范围和续接。

改动目录信任、Windows 启动配置或文件隔离时，以及正式发布前，在 NoEnding **应用外的普通 Windows 桌面终端**补跑专项。临时目录所在卷需支持目录联接、硬链接和访问控制列表（ACL），测试进程需能创建受限子进程。不要为运行测试放宽内嵌终端权限。

```powershell
cargo test --locked --lib windows_terminal_integration_ -- --ignored --test-threads=1
```

专项应运行 5 项，覆盖 Claude Code 临时配置与原生历史、普通会话和智能体的实际读写边界、目录联接拒绝、Codex ACL 生效与回收、硬链接和旧档案保护。它们使用临时工作区，默认标为 `#[ignore]`，常规 `cargo test --all-targets` 不会执行。核对实际通过数和退出状态。未在 Windows 桌面运行时，单独记录未覆盖项，交叉编译或匹配零项均不算通过。

## Windows 连接器升级回归

在 Windows 交互式登录环境中构建正式版后，在 `src-tauri` 下运行以下 PowerShell 命令。使用自定义 Cargo 输出目录时，将第一行换成当前构建的 release 目录。

```powershell
$env:NE_WINDOWS_RELEASE_DIR = (Resolve-Path .\target\release).Path
cargo test --locked --lib managed_release_wakes_only_the_registered_desktop -- --ignored
```

可选设置 `NE_WINDOWS_PREVIOUS_V1_CLI` 指向受信任的旧版 v1 `ne.exe`，额外验证旧路径升级和仍在运行的旧连接器。用例将本次构建的 `ne.exe` 和 `noending.exe` 复制到临时目录，使用隔离 Home 和独立安装标识。启动 MCP 后、首次工具调用前替换测试安装目录的 CLI。原 MCP 应能正常启动、查询和停止该临时后台。此用例不授予测试进程桌面会话权限。真实宿主验收还需在已接入的应用中验证原生会话身份和查信。
