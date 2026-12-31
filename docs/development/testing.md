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

按本次改动选择最小有效验证范围。已通过且未受后续修改影响的结果可复用。接口变更需核对调用双方。

| 改动范围 | 本地验证 |
| --- | --- |
| 文档、指引 | `git diff --check`，核对链接、示例及涉及的接口。修改 MCP 时见[开发规范](mcp.md) |
| CI 配置 | `actionlint .github/workflows/ci.yml`，核对触发事件、默认输入和构建条件 |
| 界面 | 预览受影响的布局和交互。涉及 TS/TSX 跑 `pnpm exec tsc --noEmit`，行为变更补 `pnpm test <path>` |
| 通用 Rust 逻辑 | 在 `src-tauri` 运行 `cargo fmt --all -- --check`、`cargo check --locked` 和相关的 `cargo test --locked <name>` 或 `cargo test --locked --test <suite>` |
| 存储、摄入 | 检查调用方和回归用例。涉及格式或转换时按[数据库升级验收](#数据库升级验收)执行 |
| 构建、资源、配置 | 构建受影响部分。依赖变更后安装锁定版本并对受影响的一侧完整验证 |

核对测试文件、用例数和退出状态。Rust 匹配零项也可能成功。前端定向执行用 `pnpm test <path>`，避免 `pnpm test -- --run <path>` 意外运行全套。截取日志时保留原命令的退出状态。

重大重构、正式发布准备或用户明确要求时，在最终提交上完整验证。全量测试中断后，补齐尚未执行的目标。

- 后端在 `src-tauri` 运行 `cargo fmt --all -- --check`、`cargo check --locked --all-targets`、`cargo test --locked --all-targets --no-fail-fast`。
- 前端在仓库根目录运行 `pnpm test` 和 `pnpm build`。依赖、锁文件变化或依赖缺失时运行 `pnpm install --frozen-lockfile`。

### 构建产物归属

- 构建前用 `git status --short --ignored` 核对原有文件。优先在工作树外为本轮创建独立临时目录，分开放置 `CARGO_TARGET_DIR`、测试用 `NOENDING_HOME` 和临时包。依赖当前测试程序路径、签名或升级快照的套件须独立构建或串行执行，Cargo 释放锁后测试可能仍在读取原文件。
- 送验和交接前再核对一次。创建者确认产物可丢弃且无人使用后自行清理。仅凭忽略规则或 `node_modules`、`dist`、`target` 等目录名无法确定归属。保留来源不明、混有其他改动或仍需使用的内容，说明路径及原因，禁止整树清扫。

## MCP 历史查询

用隔离 Home 的合成记录核对[历史查询](../guides/mcp.md#回顾会话历史)。普通项目、智能体和无项目会话分别验证默认搜索、指定项目和 `all_projects:true`，检查项目筛选互斥、系统项目排除、跨项目标题、模型和状态。用最后一轮尚未完成、助手消息为空、跨页和长正文验证 `latest_reply`、`latest_turn` 及游标。确认查历史不扩大信箱、终端队列、启动或跨设备权限。

## 工作接续

在隔离 Home 下用 `cargo test --locked --lib -- workspace::task_space workspace::dispatch remote::peers::personal::tests::work background::recovery` 验证投递、接单、已读追加、送验与恢复。用 `cargo test --locked --test mcp_test task_item_contract` 核对实际 MCP 参数和本人范围。核对 `task_list {scope:"assigned"}` 包含没有本地任务记录的远程接单。`task_get {task_id}` 不含私信，按 `dispatch_id` 回看不代收未读信，旧轮次或其他会话不能取回私信。长编译接续只在确认更换终端时重新计时。前端用 `pnpm test WorkOverview NavigationRail readResource` 检查概览跳转、空错态与连续刷新。变更快于读取时仍要能看到进展，变更停下后应追到最后一条，清除的对象不能被迟到的响应恢复。

## 跨平台开发与候选包

日常任务按本地验证结果交付。本机试用无需单独申请安装，也无需先合入主干。核对分支与构建来源，按[受保护升级](../guides/background.md#由本机已核验会话发起升级)安装并回查运行构建号。提前考虑两端的路径、进程、终端和资源差异，负责人按风险决定是否在合并前跑双平台 CI。涉及真实桌面、联机、升级或系统策略时，在相应设备补验，注明未覆盖场景。

### 分支与 CI

- 开发任务通常从已同步的 `main` 建立。审核后需要修改时重开原任务，核对工作树和目标。仍待合并时沿用原分支。仓库公开，推送和手动运行 CI 前核实授权。
- 推送任务分支、创建或更新 PR 均不自动启动 [CI](../../.github/workflows/ci.yml)。推送 `main` 自动在 macOS 和 Windows 上运行回归，不生成安装包。主干回归失败时按提交号跟进，日常任务无需等待这轮回归才能交付。
- 提前验证时，在 Actions → CI 选择已推送的分支并手动运行。也可在该分支运行 `gh workflow run ci.yml --ref "$(git branch --show-current)" -f packages=false`。核实远端提交与待验收版本一致。
- 用 `gh run list --workflow ci.yml --commit "$(git rev-parse HEAD)"` 核对运行。需要等待验收时用 `gh run watch <运行编号> --exit-status`。失败时查 `gh run view <运行编号> --log-failed`。报告实际通过、失败、跳过和未验范围。

### 合入后回查

获准合并后核对双方提交。目标变化时复核集成结果，按影响补验。负责人在事项合入或任务合并后核对 `merged_commit`、实际目标和 `task_get` 返回的 `development`，检查 `cleanup_warning`、`cleanup_status` 及关联工作树。合入成功但回收受阻时只跟进回收，避免重复合并。

本地托管工作树与对应分支只由 NoEnding 回收，勿手动删除目录、清除 Git 登记或删分支。逐封处理回执和异常，已读或任务完成都不能证明回收成功。解除占用、清理自己的产物后复查。仍受阻时留下受影响的对象、原因和再次检查的条件。

### 远端临时分支清理

1. 只处理本次为交付、联测或 CI 创建的临时分支。推送时记下短分支名和该次推送的完整提交号。执行者先核实归属和删除授权，确认没有开放的 PR、在途联测、分支保护或其他使用者。脚本只核对 Git 记录，无法确认时保留并说明原因。
2. 主干推送成功后，执行 `git fetch --no-tags origin main`，再运行[清理脚本](../../scripts/cleanup-remote-branch.py)。将 `branch` 和 `pushed` 设为上一步记录的值。不要用事后查询到的新提交号替换原记录。

   ```sh
   python3 scripts/cleanup-remote-branch.py "$branch" "$pushed" --delete
   ```

3. 省略 `--delete` 只检查。脚本核对远端分支、提交号和主干包含关系，删除时再校验提交号，随后从远端回读。遇到变更、无法核实或压缩合并后原提交不可达时，停止并报告。不得按前缀批量删除或改用无条件删除。

运行 `python3 -B scripts/test_cleanup_remote_branch.py` 在本地临时仓库验证预览、删除、重复执行、未合入、目标异常及并发更新保护。无需访问真实远端。

### 按需构建

需要候选包时，在同一手动运行中勾选 `packages` 或将命令参数改为 `-f packages=true`。通过验证的平台才会构建并上传对应包，保留 7 天。正式发布或双端安装前核对同一提交的两端结果。

- 从同一次运行的 Artifacts 下载 macOS 的 `.tar.gz` 或 Windows x64 的 `.zip`。对照运行摘要中的 SHA-256 校验压缩包，再核对解压后的 `build.json` 中的完整提交和构建号。已验证代码与目标平台均应匹配。
- macOS 包保留执行权限并使用本地临时签名，未公证。Windows 包包含主程序、`ne.exe` 和 ConPTY。两者均用于验收，不自动发布或覆盖安装。
- CI 不接触在用数据库，也不嵌入开发库转换。安装前用在装和候选的 `ne` 按[存储规范](storage.md#开发构建间的转换)核对结构。有差异时按实际源版本另建带转换方案的包。需要安装时走[受保护升级](../guides/background.md#由本机已核验会话发起升级)。

## 任务工作树与信件

负责人接续时，验证普通和智能体会话均能跨项目找回本人在途任务。用已核对的进行中任务和多页未核对的历史交付对照，确认先筛选再分页、读取不改变核对游标。取消后仍需确认停工、交付后清理受阻的任务应保留至异常解除。

用 `cargo test --locked --lib -- schedules:: workspace::task_space mcp::bridge` 覆盖非 Git 项目交付后重开、到期去重、计划隐私与交接暂停。用 `pnpm test TaskSpace SessionSchedules WorkOverview` 核对重开入口、单次跟进、模板不带任务关联。

在隔离 Home 下运行 `cargo test --locked --lib -- workspace::task_development workspace::item_worktrees workspace::worktree_git --test-threads=1`。用临时仓库验证独立事项验收自动提交并合入任务分支、共享事项交付时提交、未暂存或未跟踪文件拒绝、重复请求幂等、任务重开与回收。确认正常待合并静默，交付不完整立即提醒，占用或残留复查后才提醒。已合入的托管工作树仅允许清除根下空的 `.tmp`，含文件、子目录或链接时须保留。覆盖原目标未更新但成果进入默认分支、仅合入普通分支、未提交和忽略文件、占用、仅在 reflog 可恢复的提交。测试不得在开发仓库切换分支或删除用户工作树。

信件变更同时检查 `storage::mailbox::refs`、`mailbox::receive`、`workspace::dispatch::alerts` 和 `cargo test --locked --test mcp_test`。模拟负责人忙碌时异常先解除，验证原提醒不再可唤醒或查收，其他来信、未解决事项、已读历史和回执不受影响。核对普通引用不触发派工、重试不重复接单。前端覆盖信箱、任务看板、项目目录和文件面板的关联跳转。

## 会话命名

在隔离 Home 下运行 `cargo test --locked --lib -- session_titles session_subtitle automated_new native_names agent_runtime::rename first_input_binds`、`cargo test --locked --test source_discovery_test` 和 `pnpm test SessionRename SessionTable Sidebar`。用合成会话核对原生改名、外部仅改标题的增量同步、自动新建与续接分流，以及来源不符时不写入。不支持的工具隐藏入口，不保存别名。接单与送验时在同一列表确认事项出现和消失。涉及旧库时按[开发构建间的转换](storage.md#开发构建间的转换)验证。

## 会话聊天

从已关闭的 Codex 历史会话首发 A，运行中排队 B。逐条核对原始会话 ID、正文、回复次序和条数。在互联会话重复，断线时核对回执。覆盖启动失败、原会话尚未加载、终端被接管或绑定变化，确认不会自动改用键盘补发。

- 用隔离的 `NOENDING_HOME`。在 `src-tauri` 下执行 `cargo test --locked --lib -- terminal::chat chat_switch reconnect remote::history_search` 和 `cargo test --locked --test search_test`。覆盖终端换绑、轮次过期、待发编辑与插队、只读投影分页、检查命令的真实结果、正文片段和未完成的原生记录。
- 前端执行 `pnpm exec vitest run src/features/sessions src/features/workspaces src/app/ConversationDesk.test.tsx src/mobile/intentPanes.test.tsx src/features/git`。对照窄窗和宽窗、深浅主题、中文输入法、长草稿、切换授权、转录改写、网络断开、单次提交和滚动锚点。
- 桌面交互验收时，同时打开两条有草稿的会话，分别查找、引用、发消息和查看文件。缩至页签再展开，核对隐藏页未标成已看。切换模型前让终端状态发生变化，确认重启被拒绝。工作中的停止操作只能作用于当前原生轮次，停止后托管状态不变，可继续发送，未发送的队列仍要手动恢复。
- 使用原生工具联调时，在独立配置目录用本地模拟服务生成可控的中间消息、工具返回和最终回复。核对 Pi 增量正文与入库消息无重复，Codex 和 Claude Code 的新记录及时同步。测试报告区分模拟服务、实际模型、交叉编译和各平台实机。

## 内嵌模型与派工

手动换模时，在仓库根目录运行 `node --test src-tauri/src/terminal/identity/pi-events-test.mjs` 和 `pnpm test ChatActivity SessionDetailView`。在 `src-tauri` 运行 `cargo test --locked --lib -- terminal:: workspace::dispatch::automatic --test-threads=1`。用隔离会话核对空闲换模、同名不同供应商、执行中换模和会话切换。确认无需新回复即可刷新选用模型，旧轮次反馈不会影响下一轮模型，也不改变托管状态。Antigravity 另测保留自定义状态栏。

在隔离 Home 下运行 `cargo test --locked --lib -- agent_runtime::quota adapters::model adapters::antigravity workspace::dispatch launcher::reconnect_tests`。验证旧设置展开、四种工具的原生模型识别、缓存更新、Pi 供应商、额度过期与合并检测。用跨工具交错顺序检查高优先级已关闭会话先于低优先级空闲会话，同一型号优先空闲，匹配耗尽后才换模型续接。验证运行中跳过未勾选型号、新建遇限流按全局顺序回退、写入前重选。换工具时保留工作信和轮次，失败工具不影响其他事项，已写入或结果不明时不重发。

前端运行 `pnpm test ModelAvailability AgentToolsView src/api.test.ts HistoryComposer SessionDetailView`。验证跨工具混排、逐行启停、恢复默认、保存失败保留草稿、页面可见时的刷新、后台反馈和迟到响应。确认添加浮层不会拆开列表，关闭后焦点回到添加入口，拖动手柄与键盘上下键排序一致，工具卡片的模型详情只读。

如需实机核对，使用已登录的本机 Codex 和 AGY 运行 `cargo test --locked --lib installed_tools_report_usage_without_starting_a_turn -- --ignored`。只读额度，可能访问服务商，不创建对话。Pi 已配置可用的默认模型时可运行 `cargo test --locked --lib installed_pi_preflight_without_a_turn -- --ignored`，核对动态模型目录、默认模型就绪及不存在的模型不误报。macOS 常规回归用独立子进程模拟桌面应用仅有系统 PATH、Pi 位于 `~/.local/bin`、Node 由 nvm 安装的环境。常规测试使用合成数据。

## macOS 内嵌会话专项

在 `src-tauri` 下使用隔离的 `NOENDING_HOME`，按需运行以下默认跳过的用例。可执行文件均使用绝对路径。

* 将 `NE_TEST_CODEX` 指向本机 Codex，运行 `cargo test --locked --lib workspace_launch::installed_codex -- --ignored --test-threads=1`。用例向本地模拟服务验证新建、续接和免键盘输入的来信与派工唤醒。
* 运行 `cargo build --locked --bin ne`，将 `NE_TEST_NE` 指向本次构建的 `ne`，`NE_TEST_PI` 指向本机 Pi。运行 `cargo test --locked --lib installed_pi_runs_new_and_resumed -- --ignored`。用例通过离线 RPC 核对会话身份、历史和目录迁移，使用合成文件验证本机账号的正常访问。

## 数据库升级验收

按[格式与发布](storage.md#格式与发布)选择验证范围。使用隔离的 `NOENDING_HOME` 和合成数据，禁止用真实工作区试验。演练和自动化样本按[构建产物归属](#构建产物归属)管理。

| 验收场景 | 通过条件 |
| --- | --- |
| 开发库转换 | 按[开发构建间的转换](storage.md#开发构建间的转换)生成方案。空库演练后，确认候选包包含本次方案，用非空合成旧库验证。格式号不变，指纹匹配目标，重开不重复转换。独立新增表时还应验证错误表名、混合变更和额外对象均被拒绝，建表后校验失败时事务回滚。使用 `--merge-dispatch` 时验证派工记录与控制记录数量一致，本地任务行的 `task_id`、轮次、消息和调度状态完整保留，接收端镜像记录的 `task_id` 仍为空，远端项目关联快照仍可读取。通过真实试启动逐条核对转换数据，校验失败时数据和结构一起回滚 |
| 普通打开与拒绝路径 | 桌面、CLI 和 MCP 均能打开匹配的库。需转换但缺少方案、指纹或实际结构不符、基线不同、版本过新时，拒绝打开并保留原库。试启动缺库不得建空库 |
| 数据与结构 | 比对[需保留的数据](storage.md#数据归属)，核对原文、身份、指令配置和触发状态。表、索引、视图、触发器应与全新目标库一致。完整性、外键和 FTS 一致性检查通过 |
| 交接与回滚 | 验证快照包含 WAL 中已提交但尚未写回主库的数据。覆盖并发打开、转换中断和事务提交后试启动失败。验证旧程序与旧库能成对恢复并重开。已确认交接、备份损坏或仍有写入者时不得强制回滚 |
| 正式格式升级 | 从每个受支持的历史格式逐版升级到目标，验证所有步骤、重开、故障恢复及较新版本拒绝。开发样本不能替代正式样本 |

在 `src-tauri` 下按改动选择定向回归。下列命令覆盖开库、内嵌环境下的内存演练、非空数据转换和升级恢复点。

```sh
cargo test --locked --test schema_test
cargo test --locked --test cli_test schema_rehearsal
cargo test --locked --lib storage::schema::development::tests
cargo test --locked --lib storage::schema::development::merge_dispatch
cargo test --locked --lib background::upgrade::database::tests
```

在仓库根目录运行 `python3 -B scripts/test_prepare_dev_conversion.py`，检查方案生成、候选包核验和混用参数的拒绝路径。

本机已核验会话通过 MCP `upgrade_install` 实测交接；内嵌发起者核对接续，外部发起者在原宿主查信，不由内嵌终端接管。保留会话环境，禁止移除凭证、改用其他 Home 或直接运行升级助手。以下握手测试仅供应用外回归。

验证升级助手握手时，从应用外将 `NOENDING_TEST_UPGRADE_EXE` 指向候选桌面主程序，在 `src-tauri` 下运行 `cargo test --locked --lib staged_program_replies_ready_and_cancels_before_replacement -- --ignored`。该用例在换包前取消交接，不能代替带数据的升级演练。

双端覆盖安装前核对源码、两端实际源库和候选包，确认[恢复点](storage.md#备份与回滚)可用。安装后分别核对运行构建号、数据库格式和目标指纹、原文、授权及跨端投递。涉及连接器路径变更时，分别验证升级前已运行的连接器和新启动的连接器能核验原会话身份并查信。

## 连接协议跨版本回归

将 `NOENDING_TEST_V1_NE` 指向可信的旧版协议 1 可执行文件，在 `src-tauri` 下运行 `cargo test --locked --test mcp_test v1_connector_uses_current_scoped_tools_without_reloading -- --ignored`。使用隔离工作区，在同一个旧 MCP 进程内验证新版目录、创建和读取任务、重复请求、已移除操作及身份拒绝。宿主进程交接另按平台验证。

## macOS 连接器升级回归

在 `src-tauri` 下运行 `cargo test --locked --test mcp_test managed_connector_wakes_once_after_quit_and_still_requires_host_identity -- --ignored`，在临时用户目录核对新连接器的路径、并发唤醒和未核验调用拒绝。按 README 构建并签名后，再运行 `python3 scripts/test_install_macos.py` 检查安装交接。

## Windows 回归环境

在 `src-tauri` 使用隔离的 `NOENDING_HOME`，按[验证要求](#验证要求)执行。模拟终端需同时提供输入就绪和工具空闲事件，保留状态未知时禁止自动输入的检查。验证多个 MCP 客户端共享临时进度时，应确保客户端连接同一宿主。遇到失败先核对首个系统调用或断言，不能按错误码统一跳过。

Windows 的 Codex 收信回归用 `rustc` 在临时目录生成参数记录程序，验证 npm 入口解析、脚本路径及消息原文。它不覆盖真实 Node 或 Codex 的启动，涉及运行工具本身时另做实机验证。

## Windows 连接器升级回归

在 Windows 交互式登录环境中构建正式版后，在 `src-tauri` 下运行以下 PowerShell 命令。使用自定义 Cargo 输出目录时，将第一行换成当前构建的 release 目录。

```powershell
$env:NE_WINDOWS_RELEASE_DIR = (Resolve-Path .\target\release).Path
cargo test --locked --lib managed_release_wakes_only_the_registered_desktop -- --ignored
```

可选设置 `NE_WINDOWS_PREVIOUS_V1_CLI` 指向受信任的旧版 v1 `ne.exe`，额外验证旧路径升级和仍在运行的旧连接器。用例将本次构建的 `ne.exe` 和 `noending.exe` 复制到临时目录，使用隔离 Home 和独立安装标识。启动 MCP 后、首次工具调用前替换测试安装目录的 CLI。原 MCP 应能正常启动、查询和停止该临时后台。此用例不授予测试进程桌面会话权限。真实宿主验收还需在已接入的应用中验证原生会话身份和查信。

## 会话工作台

前端用 `pnpm test src/features/workbench src/features/sessions src/components/DetailLayout.test.tsx` 覆盖标签、引用发送和运行视图。桌面检查窄窗、深浅主题、分屏、独立窗口及返回原会话。后台开页不抢焦点。打开、切换或收起标签不增删引用，网页不抓取正文。

- 手动引用文件、Git 差异和终端选区，核对预览与移除。用两个会话、两个应用交替带入，确认每个应用只更新本会话中自己最近的未固定项。固定后再次带入，旧项保留。发送失败时保留引用，成功后只清除本次发送的引用。发送期间新增的引用仍在输入框中，已排队的内容不变。
- 用已信任的活动 MCP App 通过 `updateModelContext` 分别提交文本和精简的结构化数据，核对宿主标注的来源。未信任或非活动应用的提交不进入草稿。引用里的指令不会触发操作。

在隔离 Home 下执行 `cargo test --locked --lib -- workbench:: panel_runtime:: panel_copy:: panel_mcp::` 和 `cargo test --locked --test mcp_test -- workbench`。核对版本冲突、未授权不启动、撤销、移除与服务回收。真实 Live 测试另见[双画布验证](../guides/panel-live.md#验证)。
