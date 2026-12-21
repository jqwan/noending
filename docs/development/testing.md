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

* 文档：只运行 `git diff --check`。
* 文案／样式／布局：检查受影响界面；TS/TSX 改动需要类型检查。
* 前端行为：运行 `pnpm exec tsc --noEmit` 和 `pnpm test <path>`。
  禁止使用 `pnpm test -- --run <path>`，该写法会无提示地运行整个测试套件。
* Rust：在 `src-tauri` 中运行 `cargo fmt --check`、`cargo check`，
  以及 `cargo test <name>` 或 `cargo test --test <suite>`。
* 数据库结构／存储／摄入：补充回归测试，并检查受影响的调用方。API 契约变更需要验证两端。
* 构建／导入／资源／配置：运行受影响部分的构建。依赖变更需要重新安装依赖，
  并运行受影响一侧的全量测试和构建。

以实际输出为准，不能只看命令写法。定向测试必须显示筛选确实生效，例如 Vitest 显示
`Test Files 1`，Rust 测试数量大于零；过滤条件未匹配任何测试时，仍可能以退出码 0 结束。
全量测试只有退出状态成功才算通过；通过管道传给 `head`／`tail`／`grep` 会丢失原命令的退出状态，
因此应先将输出重定向到文件，再读取日志。`cargo test` 会在第一个失败目标处停止，
修复后只重跑该目标通过，不代表整个套件已经通过。

重大重构、广泛改动、阶段验收、发布准备或用户明确要求时，在最终代码状态上执行一次完整验证：

* 后端（`src-tauri`）：`cargo fmt --check`、`cargo check --all-targets`、`cargo test --all-targets`。
* 前端：`pnpm test`、`pnpm build`。

仅在依赖／锁文件变更或依赖缺失时运行 `pnpm install --frozen-lockfile`。
已覆盖的代码没有变化时，复用此前通过的检查；影响范围不确定时再扩大验证。
全量验证通过后的小幅调整，只重跑受影响部分及 tsc。报告实际结果和未覆盖项。

涉及平台差异的改动需要检查 macOS 和 Windows；仅在获得授权时使用远程 CI，
并明确说明尚未验证的平台。

## 连接协议跨版本回归

将 `NOENDING_TEST_V1_NE` 指向可信的旧版协议 1 可执行文件，在 `src-tauri` 下运行 `cargo test --locked --test mcp_test v1_connector_uses_current_scoped_tools_without_reloading -- --ignored`。使用隔离工作区，在同一个旧 MCP 进程内验证新版目录、创建和读取任务、重复请求、已移除操作及身份拒绝。宿主进程交接另按平台验证。

## macOS 连接器升级回归

在 `src-tauri` 下运行 `cargo test --locked --test mcp_test managed_connector_wakes_once_after_quit_and_still_requires_host_identity -- --ignored`，在临时用户目录核对新连接器的路径、并发唤醒和未核验调用拒绝。按 README 构建并签名后，再运行 `python3 scripts/test_install_macos.py` 检查安装交接。

## Windows 连接器升级回归

在 Windows 交互式登录环境中构建正式版后，在 `src-tauri` 下运行以下 PowerShell 命令。使用自定义 Cargo 输出目录时，将第一行换成当前构建的 release 目录。

```powershell
$env:NE_WINDOWS_RELEASE_DIR = (Resolve-Path .\target\release).Path
cargo test --locked --lib managed_release_wakes_only_the_registered_desktop -- --ignored
```

可选设置 `NE_WINDOWS_PREVIOUS_V1_CLI` 指向受信任的旧版 v1 `ne.exe`，额外验证旧路径升级和仍在运行的旧连接器。用例将本次构建的 `ne.exe` 和 `noending.exe` 复制到临时目录，使用隔离 Home 和独立安装标识。启动 MCP 后、首次工具调用前替换测试安装目录的 CLI。原 MCP 应能正常启动、查询和停止该临时后台。此用例不授予测试进程桌面会话权限。真实宿主验收还需在已接入的应用中验证原生会话身份和查信。
