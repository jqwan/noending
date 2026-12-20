# NoEnding CLI

CLI 通过同一 Home 的[后台服务](background.md)核验当前会话，按所属项目和现任职位查询或编辑数据。帮助、接入状态和运行工具基础信息可直接查看。普通命令完成后退出，不自动扫描会话、技能或项目；协作室 `room join` 会维持本次参与的心跳进程，退出参与或协作停止后结束。`ne` 是短命令，`noending` 保留完整名称，子命令不使用缩写。输出为 JSON，日志不写入标准输出。

会话也可以使用 `ne mcp serve [--home PATH]` 启动 stdio MCP 服务，直接调用同一业务能力。该服务保持连接期间运行，标准输出专供 MCP 协议；配置及工具见 [MCP 使用说明](mcp.md)。

## 后台命令

执行 `ne service status` 查看进程和内嵌终端数量，使用 `ne service start` 静默启动，使用 `ne service stop` 或 `ne service restart` 停止或重启。独立 shell 不会自动启动后台。已接入的外部会话通过受管 MCP 调用业务接口时可按需唤醒。`ne status` 检查工作区接入，不能用它判断后台是否运行。

外部会话可使用全部四个命令。内嵌终端只能查询后台状态。停止和重启会结束空闲的内嵌终端。无法确认全部空闲时返回 `service_busy`。详见[后台运行](background.md#从终端管理)。

## 安装

桌面开发直接使用 `pnpm tauri dev`。调试构建的内置技能入口和后台提取入口使用当前运行的程序执行 CLI，不依赖同目录中可能残留的旧 `ne` / `ne.exe`。

需要独立控制台程序或配置 MCP 时，在 `src-tauri` 执行 `cargo build --bins`，得到桌面程序 `target/debug/noending` 和控制台程序 `target/debug/ne`（Windows 加 `.exe`）。

可以直接运行控制台程序，也可以安装两个命令到已有的 PATH 目录：

```sh
./target/debug/ne cli install --dir ~/.local/bin
ne cli status --dir ~/.local/bin
ne cli update --dir ~/.local/bin
ne cli uninstall --dir ~/.local/bin
```

安装包可使用应用的可执行文件运行同一安装命令，例如 macOS：

```sh
/Applications/NoEnding.app/Contents/MacOS/noending cli install --dir ~/.local/bin
```

Windows 使用 `ne.exe` 或 `noending.exe cli install --dir <目录>`，生成 `ne.cmd` 和 `noending.cmd`。将所选目录加入 PATH；这些命令不修改 shell 配置。install 不覆盖已有文件，update 和 uninstall 只操作有 NoEnding 管理标记的普通文件，拒绝覆盖其他命令或符号链接。status 检查两个入口是否存在、是否受管理、是否指向当前程序。移动应用后，用新位置的程序执行 cli update 修正入口。

## 内置技能

桌面应用启动时在技能库提供统一的 `noending` 技能，默认不为运行工具或项目启用。在项目详情的「配置技能」或技能详情中启用，也可配置用户级启用；之后新建或重新启动对应运行工具会话以加载。

统一入口按请求选择产品帮助、智能体档案、记忆检索、任务管理、会话信箱和摘要提取参考，共用身份发现、访问入口及写入规则。检索不自动创建任务、发信或刷新摘要。终端控制、`ne agent self` 和智能体档案会话的信箱操作需要同一 Home 的后台运行。主窗口可以关闭。

内置技能的 `references/access.json` 提供固定到当前 Home 的 CLI 绝对路径，入口随技能分发，不修改全局 PATH，也不自动配置 MCP。该入口已带 `--home`，调用时不重复追加；独立安装的普通 `ne` 命令仍可按本文方式选择 Home。已有 MCP 连接应核对 `status.home` 与技能 Home 一致。

应用更新只维护内置定义、操作参考及访问入口，保留其他支持文件；项目／用户级停用和删除源文件的卸载不会在重启时被恢复。存储位置变更后保留现有技能源和加载链接，更新它们访问的 Home。同名、未经应用管理的目录会保留，不自动覆盖。

macOS 内嵌终端中的 Codex、Claude Code、Pi、Antigravity 及其子进程沿用工具本身的访问设置。NoEnding 对工作区数据库和智能体档案实行[终端文件隔离](agent-roles.md#终端文件权限)，普通项目和工具数据目录按本机权限访问。内嵌终端中的 `ne` 和 MCP 通过桌面端的本地连接访问工作区，桌面端逐次核验会话身份和当前操作权限。

在 macOS 和 Windows 上，内嵌终端默认信任当前工作区已登记的未归档项目目录和智能体本人的档案目录。自动发现的项目也适用。Codex、Claude Code、Pi、Antigravity 可以在启动时加载这些目录的项目配置和扩展。重装或切换版本后，使用原数据目录即可沿用。此规则只适用于登记目录本身，未单独登记的子目录不会继承它，终端的文件访问范围也不会扩大。

在项目详情里重置目录信任，或同一路径下的原目录被替换后，请先从桌面端手动打开该目录并确认。运行工具明确拒绝时仍以其设置为准。NoEnding 不会把项目自动写入工具的全局信任列表。工具登录和其他风险确认仍由用户完成。

macOS 内嵌终端新建会话时，记录写入运行工具的原生目录。NoEnding 核对会话 ID、项目目录及所选记录。每次启动的临时配置保存在 `runtime/terminals/<终端 ID>/`，不会登记为会话来源。关闭终端时删除该目录，异常退出后在下次启动时清理已释放运行锁的目录。旧版 `terminal-state` 可能仍含唯一的转录，需先核对原生记录和来源登记再清理。

- Codex 使用原生 `CODEX_HOME`，包括分段历史、索引和写入锁。支持写入锁的版本使用同一目录时，同一线程只能由一端写入。如果提示线程占用，先让另一端释放该会话。
- 续接旧的独立 Codex 会话时，如果原生目录中缺少对应记录且无需补齐历史分段，NoEnding 会核验来源，在同一磁盘卷上通过硬链接恢复原生入口。遇到两份独立记录时，内嵌终端停止续接并保留双方。只有旧目录持有的分段历史仍经旧路径核验和续接。
- Claude Code 共享原生 `projects` 下的会话记录，启动配置单独准备。仅存在于旧目录的记录仍可通过原来的方式续接。
- Pi 新建时使用原生会话目录，续接时指定已核验的文件。档案搬迁等需要适配原工作目录的场景仍使用隔离入口。每个内嵌 Pi 终端绑定一条会话，切换会话会结束该终端的授权。在 macOS 上，内嵌 Pi 和普通终端使用同一份原生 `auth.json`。登录、刷新和退出登录都会影响使用该文件的 Pi 终端。旧登录已经失效时，请在 Pi 中执行一次 `/login`。目录信任和启动配置仍按次准备。
- macOS 内嵌 Antigravity 使用当前用户的默认钥匙串。NoEnding 在临时主目录中链接系统钥匙串目录，工具自行读取和更新登录状态。关闭终端只移除临时入口，系统的钥匙串设置保持不变。

旧版已搬迁的工作区可能在原生记录中保留历史工作路径。NoEnding 仅在会话、项目、工作目录登记、原生 ID 和所选记录一致时识别原路径。详见[数据存储目录](background.md#数据存储目录)。

旧版已搬迁的工作区在下次配置受管连接器时，会依据已有记录更新旧路径，重新核验连接身份。自定义命令、额外参数及指向其他工作区的配置会保留并提示冲突。

macOS 上，Antigravity CLI 的新会话使用原生数据库及其索引。已登记在旧隔离目录的会话仍使用对应目录中的数据库及日志，避免覆盖同名历史。内嵌终端的会话通知写入临时主目录中的 `~/.gemini/config/hooks.json`，供启动后的第一轮直接加载。个人 Hook 配置保持原样。NoEnding 不再限制运行工具使用本机代理的端口。

参数依据：[Codex CLI](https://developers.openai.com/codex/cli/reference)、[Claude Code CLI](https://code.claude.com/docs/en/cli-reference) 与[沙箱说明](https://code.claude.com/docs/en/sandboxing)、[Antigravity CLI 权限](https://www.antigravity.google/docs/permissions?tab=cli)、[Pi 安全模型](https://github.com/earendil-works/pi/blob/main/packages/coding-agent/docs/security.md)。

## 查询

`ne --help` 列出命令组，`ne task --help` 查一组，`ne task item note --help` 只看指定操作。目录登记、来源同步、摘要配置、会话与项目归档恢复、永久删除事项由用户在桌面操作。CLI 保留独立的计数、团队成员增减、等待和后台提取命令。

```sh
ne --help
ne status
ne freshness
ne freshness --session <id>
ne freshness --task <id>
ne freshness --project <id>
ne runtime list
ne project resolve
ne project resolve --path /absolute/project/subdirectory
ne session list --project <id> --scope all
ne session list --title "摘要" --path /absolute/path
ne task list --title "任务名称"
ne project list --path /absolute/path
ne project count
ne task count --project <id>
ne session count --scope all
ne search --query "关键词" --project <id>
ne session resolve --tool codex --native-id <原生线程id>
ne session show <id>
ne session summary <id>
ne session summary <id> --item 2 --revision 3
ne session messages <id> --limit 8
ne session messages <id> --cursor CURSOR
ne session messages <id> --from 40 --to 48
ne session messages <id> --content-cursor CONTENT_CURSOR
ne session search <id> --query "关键词"
ne task list
ne task show <id>
ne project list --scope unarchived
ne project show <id>
ne project summary <id>
```

项目详情和完整任务详情中的 `responsible_agent` 给出现任负责人的 `id` 和 `name`。空缺时返回 `null`，智能体档案项目没有项目负责人席位，也返回 `null`。MCP 的 `object_get` 返回相同字段。

各命令支持 `--help`。列表支持 `--cursor` 和 `--limit`，默认每页 20 项、最多 50 项，按 ID 排序；会话和任务默认查询未归档项，也可选择 `archived` 或 `all`。

`count` 使用对应列表的筛选条件，一次返回完整的 `count` 和统计范围 `scope`。项目总数包含智能体项目，`agent_count` 单列同一范围内的智能体项目数。

三个列表的 --title 按标题或项目名称作不区分 ASCII 大小写的子串匹配，`%` 和 `_` 按原文匹配。--path 为绝对工作路径，匹配会话工作目录、任务关联目录或项目任一目录；不递归包含子目录。

`ne search` 跨会话搜索标题、关联背景和当前历史消息，复用 FTS5 及无匹配时的字面子串回退。支持 --project、--tool 和 --scope（默认 unarchived）。返回 session_id，消息命中还包含 message_id 对应的 ref_id 和当前 sequence，可用 session messages --from/--to 读取上下文。分页按相关度及稳定 ID 排序，使用 next_cursor 时保持过滤条件。搜索结果随数据库变化，不是固定快照；阅读固定消息历史仍使用下面的消息分页。

`session messages` 默认返回最近 8 条已同步消息，可用 `--limit` 指定每页条数（1～50）。每页内按消息编号从旧到新排列，下一页是更早的消息。指定 `--from` 或 `--to` 时，按编号范围从旧到新分页，包含指定端点。未指定的起点和终点分别是 1 和查询时的最新编号。查询对象须在调用会话的历史可读范围内。

`data.messages` 中每条消息有 `sequence`（当前编号）、`message_id`、`role`、`timestamp` 和 `content`。正文每次最多返回 2,000 个 Unicode 字符。出现 `truncated=true` 时，使用 `--content-cursor` 传入该条的 `next_content_cursor`，从 `data.message.content` 继续拼接，直到 `next_content_cursor` 为 null。

使用 `--cursor` 传入 `data.next_cursor` 时只需保留会话 ID，范围、筛选和页大小随游标延续。一次分页固定查询截止编号（`data.through_sequence`），历史改写使已有游标返回 `stale_cursor`。会话内搜索按大小写敏感的子串匹配完整消息，`data.items` 返回命中编号及 `snippet`。用命中编号通过 `messages --from N --to N` 读取正文，调整两端编号可查看上下文。

## 定位当前项目

`ne project resolve` 使用命令进程的当前目录，`--path` 可指定其他已存在的绝对目录。依次匹配当前目录和最近的已登记父目录；相同物理目录的路径别名也可识别，不修改数据库里的路径标识。遇到独立 Git 仓库边界时不继续归入外层项目；未登记的 worktree 可通过已有 Git common dir 身份找到项目，不按项目名称或远程 URL 猜测。

返回 `found`、`query_path`、`project`、`matched_path`、`matched_by` 和 `reason`。`matched_by` 为 `exact_path`、`physical_path`、`ancestor_path` 或 `git_family`。项目包含归档状态，已归档项目也可定位。未匹配时 `found=false`，包括未登记、未知仓库边界或物理路径映射到多个不同项目等情况；不存在的目录返回参数错误。查询不注册目录、创建项目、发现并摄入会话或改写归属，需要登记目录时由用户在桌面操作。命中登记的智能体档案目录时，返回 `agent.id` 和 `agent.archive_directory`。智能体标识来自档案目录 UUID，项目和任务操作仍使用各自的 ID。

## 运行工具可用性与提取配置

用 `ne runtime list` 查看 Codex 等运行工具。会话和摘要相关命令通过 `--tool` 指定运行工具。要查找有长期身份和信箱的智能体，请用 `ne agent list`。

```sh
ne runtime list
```

`runtime list` 单独查询当前机器，返回各运行工具的 `supports_cli`、`cli_available`、可执行文件路径、可读取的版本、`supports_extraction` 和可覆盖的运行字段。`supports_cli` 表示 NoEnding 提供可调用的 CLI 入口；有些适配器仅摄入历史，不提供这个入口。`cli_available` 仅表示本机找到可执行文件，不证明已登录、模型可用或远程请求会成功；查询只做本地版本探测，不调用模型，不改写检测缓存或提取配置。

后台摘要的运行工具、模型、provider 和推理参数由用户在「设置 → 摘要」管理。

## 按原生会话 ID 定位

`ne session resolve --tool TOOL --native-id NATIVE_ID` 查询当前 Home 中可见的已入库会话，包括已归档记录。返回的 `id` 是后续操作使用的 NoEnding 会话 ID，同时返回原生 ID、项目、标题及时间。Codex 使用原生主线程 ID；转录文件的版本后缀和内部子智能体 ID 均不标识该主线程。传入原生 ID 仅指定目标，调用者身份由桌面端核验。

## 编辑与归档

```sh
ne task create --title "任务名称" --description "说明" --project <项目id>
# 按本人当前的项目和任务负责人任命查看未归档任务
ne task list --assigned
ne task count --assigned
ne task list --scope all
ne task archive <任务id>
ne task unarchive <任务id>
ne task update <任务id> --title "新标题"
ne task update <任务id> --description "新说明"
ne project rename <项目id> --name "新名称"
ne task project list <任务id>
ne task project set <任务id> --project <项目id1> --project <项目id2>
```

总负责人可管理普通项目及任务。项目负责人能管理全部关联项目均由自己负责的任务。任务负责人可更新所负责任务的内容与事项。任务创建可重复传入 `--project` 关联多个已有项目。

task update 只更改提供的字段，保留归档状态及关联。至少提供 title 或 description，可同时提供；标题不能为空，`--description ""` 清空说明。任务及项目改名同步更新搜索索引，项目名称会标记为用户自定义，不被后续自动命名覆盖。

总负责人、该任务负责人或负责全部关联项目的项目负责人可归档和恢复任务。归档会停止当前协作，保留任务内容和任命。项目和会话的归档与恢复、目录登记由用户在桌面管理。任务可关联多个普通项目。`--assigned` 按当前任命汇总并去重，在任务列表和计数中与项目、归档范围共同生效。task project set 替换任务的完整项目列表，空列表解除所有项目关联。任务的 --path 查询匹配其关联项目当前的所有目录。

后台服务会观察这些写操作的数据库提交并刷新。CLI 不提供原始消息编辑、原生会话标题改写、项目身份修改或永久删除。

## 会话终端控制

每个已核验的活跃智能体都可用 `ne agent start 本人ID --tool codex --message "核对当前工作"` 新建自己的档案会话，用 `ne session resume SESSION_ID` 续接自己档案内其他未归档会话，无需入队或任职。新建时使用本人登记的档案目录和原始消息。已在运行的内嵌会话不会重复启动。

总负责人可在已登记的普通项目目录启动会话，也可续接已有会话。项目负责人限自己负责的项目。向已运行终端直接输入由用户在界面操作。

```sh
ne session new --tool codex --cwd /absolute/project --message "开始工作"
ne session new --tool pi --cwd /absolute/project --file prompt.txt
ne session resume SESSION_ID
ne session identity
ne session terminals --session SESSION_ID
```

可用 `--model`、`--provider`、`--effort` 覆盖运行参数。省略消息只打开 TUI。新建先返回终端 ID、`session_id=null` 和 `binding=pending`；原生会话被摄入后通过 terminals 查询实际绑定，不猜测 ID。一个会话最多一个有效的 NoEnding 运行终端。

`ne session identity` 只查询当前命令继承的 NoEnding 终端身份，返回 `data.session_id`，不接收显式身份参数，不需要自行读取环境变量或筛选终端列表。缺少终端上下文返回 `terminal_context_missing`，受支持的桌面应用及 [macOS 系统终端中的会话](mcp.md#macos-系统终端中的会话) 通过受管 MCP 调用 `session_identity`，外部 shell 单独执行 `ne` 不继承这份证明；尚未绑定返回 `sender_unbound`，等待摄入后重试。后台服务不可用返回 `desktop_unavailable`，终端失效返回 `sender_unavailable`，不回退到其他会话。此查询不启动、同步或修改会话，也不需要请求编号。

## 本会话指令

在已核验的有效会话中使用 `ne schedule`。列出和读取只覆盖本会话的普通指令，包括用户在该会话创建的指令。写操作遵循用户当前指示或持续授权。不能指定其他会话，也不能管理心跳或全局模板。跨入口接续到同一 NoEnding 会话时共用这份列表。

```sh
ne schedule list
ne schedule get ID
ne schedule create --name 复查 --message "检查任务进展" --at 2030-01-01T08:00:00+08:00 --request-id review-20300101
ne schedule update ID --revision REV --name 晨检 --message "检查任务进展" --frequency '{"kind":"daily","time":"08:00"}'
ne schedule pause ID --revision REV
ne schedule resume ID --revision REV
ne schedule trigger ID --revision REV
ne schedule delete ID --revision REV
```

列表省略提示词正文。变更前读最新的 `revision`，冲突时重新核对内容。更新为完整替换，省略时间与频率会变成手动指令。创建和更新可用 `--file FILE` 替代名称、正文与频率参数，文件为 UTF-8 JSON，字段为 `name`、`description` 和可选的 `frequency`。重试同一写请求时沿用原参数与 `--request-id`。

单次触发可用含时区的 RFC 3339 时间 `--at`。也可用 `--frequency` 指定 JSON，详见下表。

| 频率 | 示例 |
| --- | --- |
| 单次，Unix 秒 | `{"kind":"once","at":1893456000}` |
| 每隔至少一分钟 | `{"kind":"interval","minutes":30}` |
| 每天，本机时间 | `{"kind":"daily","time":"08:00"}` |
| 每周，周一至周日对应 1 至 7 | `{"kind":"weekly","time":"08:00","weekdays":[1,3,5]}` |
| 自定义重复规则，开始时间为 Unix 秒 | `{"kind":"custom","start":1893456000,"rule":"FREQ=DAILY;INTERVAL=2"}` |

创建、启用和触发需支持内嵌终端续接。手动指令不支持暂停和恢复。`trigger` 只投递一次原文，不改变原计划。检查返回的 `result` 判断是否投递成功，投递成功仍需等会话执行。

## 会话信箱

所有会话都能收信，包括来自无终端入口的工具的会话。使用信箱命令需要同一 Home 的桌面端在线，以验证当前会话身份。

```sh
ne session resolve --tool codex --native-id NATIVE_ID
ne mailbox peers
ne mailbox send --session RECIPIENT --file message.txt --request-id unique-id
ne mailbox list
ne mailbox read --message-id MESSAGE_ID
ne mailbox reply --message-id MESSAGE_ID --message "已经收到" --request-id reply-001
ne mailbox mark --message-id MESSAGE_ID --revision N --state read
ne mailbox wait [--timeout SECONDS] [--limit 50]
```

两台同账号电脑互相授权直连后，或在[工作区互联](workspace-links.md)中配对并共享本会话后，`ne mailbox peers` 返回可用地址 `contacts` 和投递记录 `sent`。将 `contacts[].address` 原样传给 `--session`。跨工作区发信返回 `queued`，可凭消息 ID 在 `sent` 中查看投递状态。对方职位不在本地生效。

`ne mailbox list` 仅返回信头和分页信息，`ne mailbox read` 返回完整正文和当前交办权限，等待返回完整信件。查、读、标记和等待默认使用已核验会话，显式传入的 `--session` 必须与之相符。写新信必须指定收件人。回信用本会话收件箱中的原信 ID 和正文，也可用 `--file` 提供正文，不接受 `--session`。回信不改变原信的已读状态。

`list` 默认查未读，可用 `--state unread|read|all`，返回 `items`、`total`、`unread` 和 `next_cursor`；total 和 unread 分别统计整个信箱的全部及未读消息，不受筛选和分页影响。后续页保持筛选并传 `--cursor`。读取不会自动已读，标记必须提供真正读到的 revision，冲突时重读。改回未读使用 `--state unread`。已读只代表查阅，不代表完成任务。

`wait` 在没有未读时由服务端持续等待。调用时已有未读立即返回 `status=messages`，否则等到新消息、取消、会话删除（`not_found`）或可选 `--timeout` 到期（`status=timeout`）。返回体与 `list` 的未读分页同构。等待、返回和取消都不改动已读状态，继续分页用 `list --cursor`，随后显式标记。等待期间后台服务需保持运行，返回消息前会重新验证身份。其他进程仍可写信。预计马上收到回信时，可以传入 `--timeout` 短时等待。时限需适配宿主的单次调用限制，收到所需回信或本轮总时限到期即结束。用户明确要求持续查收时，按指定的时长或结束条件继续。

桌面和移动端界面以用户身份发信。普通会话和智能体档案会话都凭经验证的会话身份使用信箱，发件 ID 由 NoEnding 填写。内嵌终端可用 `session identity` 查找自己的会话 ID。外部会话通过已授权的运行工具使用信箱。见[桌面会话授权](mcp.md#桌面会话授权)。

会话不能给自己发信，按后端实际采用的发件身份判断；用户界面发信不受此限制。发送返回消息 ID、收件会话和服务端时间，只证明正文已经保存。长正文直接存库，不改成临时正文文件；请求重试复用相同 request-id 和参数，不因为没有回复而重复发送。单条读取返回 `body`、`sender_session_id`、`sender_authority`、服务端时间及阅读版本。`reply` 根据原信保存的发件会话回信，保留互联地址。没有回信地址或地址已失效时，不会改投其他会话。工作区投递可以来自用户界面或协作服务。发件人有智能体身份时，`sender_authority` 附读取时的当前职位，可用来判断本次派工的范围。

[后台服务](background.md)运行时，新信会优先通知已经在用的会话。

- 已有内嵌终端时，沿用该终端的托管设置。
- 如果 ChatGPT 或独立 Codex 终端已加载这条会话，NoEnding 会在当前 Codex 数据目录检查该线程的写入锁并核对活动转录。确认匹配后，通过 [Codex 的 `queue` 命令](https://learn.chatgpt.com/docs/developer-commands#codex-queue)只发送 `【来信提醒】`。空闲时可直接开始下一轮，忙碌时等当前轮结束。正文仍由原会话通过信箱接口读取。投递提醒不会自动标记已读。
- 检测到占用但无法核对转录、缺少支持 `queue` 的 Codex 或无法确认投递结果时，NoEnding 保留未读并提示原因，不另开终端。识别范围限于当前配置的 Codex 数据目录，以及使用该线程写入锁的版本。
- 没有已加载的会话时，支持续接的工具仍可在后台启动内嵌终端，开启自动托管并带上首条 `【来信提醒】`。会话按 NoEnding Skill 的约定查信。
- 如果启动前需要确认目录，提醒会留在待处理队列。请在桌面端打开原会话并确认目录，托管终端可以接着处理原信，无需重新发信。

NoEnding 启动内嵌 Codex 和 Pi 时会跳过启动版本检查，避免更新提示拦住首条消息。这个设置仅作用于本次内嵌启动，外部终端仍沿用原有配置。更新工具时请先保存工作，再按原安装方式更新。

新建、续接或重建的内嵌终端默认开启自动托管。如需登录或输入首条消息，可在绑定会话前点击「接管终端」。已有终端通过标题栏的「开启自动托管」和「接管终端」切换输入权。托管时，指令和来信提醒在空闲、上一轮完成或状态未知时使用运行工具的原生排队方式提交。工作中或等待授权时暂缓来信提醒，失败或中断时解除托管。没有待确认的手动输入时，点击即可开启托管。若无法判断终端是否还有草稿，请先清空输入框并退出菜单，再点「确认无草稿，开启托管」。勾选「不再提示」并成功开启托管后，本机其他内嵌终端也会跳过草稿确认。请在开启托管前自行检查草稿，以免误发。等待授权时仍须先处理授权请求。开启托管时会检查已有未读来信。自动托管时，用户可以在终端下方输入消息直接提交（不写入信箱），选择运行工具的原生排队发送或立即插队，等待授权时无法使用该操作。信箱右上角的「写信」仍保存来信。

手动接管后，下方输入框隐藏，终端占用腾出的空间。重新开启自动托管后，输入框会恢复未发送的草稿和发送模式。

托管时可以用鼠标滚轮或触控板查看终端历史，支持鼠标滚动的全屏工具也可直接滚动。滚动不会触发草稿确认。若全屏工具只能通过方向键翻页，请先接管终端，避免滚动误操作菜单或命令历史。

右侧栏只显示未读，模型标记已读后自动移除；会话详情展示全部消息，可点击查看完整正文，或点「写信」向本次对话发信。自动托管关闭时用户可以在右侧栏编辑双方未读消息或原地二次确认永久删除；编辑保留 ID、来源和发送时间，不保存编辑历史。信箱随收件会话永久删除，删除来源会话不会抹掉其他会话已收到的消息。

收发和标记的运行工具操作规则见`noending` 技能的[信箱参考](../../src-tauri/skills/noending/references/mailbox.md)。统一技能需在目标运行工具作用域启用；短提醒本身不能保证未接入 CLI/MCP 的运行工具自动查收。

## 智能体名录与身份

新工作区预置 Mora、Ned、Tet、Iris 和 Quinn，由 Mora 担任总负责人。用户可以在桌面端「智能体」看板选中任一档案并新建会话。普通项目会话使用 `ne session new --cwd`。为团队成员新开会话使用 `ne agent start`。

```sh
ne agent create --name "交付协调员"
ne agent create --file profile.json --request-id create-reviewer
ne agent list
ne agent list --name "协调"
ne agent show AGENT_ID
ne agent rename AGENT_ID --name "晓雨" --revision CARD_REV --request-id rename-reviewer
ne agent start AGENT_ID --tool codex --message "请复核这次交付，完成后回信。" --request-id start-review
ne agent self
ne agent publish --file card.json --request-id publish-card
```

按用户授权更名时，先用 `ne agent show AGENT_ID` 读取该名片的 `revision`，再将它传给 `--revision`。已核验的活跃智能体会话可改自己的显示名，无需入队。团队总负责人还可改当前工作区内其他未归档智能体的名字，包括非成员。改名保留 ID、任命、联系人和会话历史。重试同一请求时保留原参数和请求编号。版本过期时重读名片，用新请求编号提交。

创建时选用 `--name` 或 `--file`。文件是 UTF-8 JSON，例如：

```json
{"name":"验收员","specialty":"发布验收"}
```

总负责人可按用户要求创建智能体，仅名称必填。`specialty` 为单行职业专长，最多 80 字。`soul_md` 可选，支持自由文本。成功返回公开的 `id` 和 `name`，同名智能体有独立 ID。重试时使用原请求编号和相同内容。新档案使用默认运行指南和 NoEnding Skill。

`ne agent list` 返回同一 Home 内未归档智能体的 `id`、`name` 和 `specialty`。`--name` 按名称片段匹配，忽略大小写，重名的匹配结果都会返回。使用返回的 ID，通过 `ne agent show` 查阅公开名片。名录和名片向每个已核验的会话开放。用 `ne team show` 查可见任命。`contacts` 自动列出有效档案会话，字段见[名片说明](mcp.md)。自行选择 `session_id` 发信。

**团队调度**　总负责人可为其他在册、未归档的成员新建独立会话。`ne agent start` 需要指定成员 ID、运行工具和任务内容。长消息可用 `--file FILE` 替代 `--message TEXT`。NoEnding 自动定位成员档案，标明发起智能体和发起会话。不能指定目录、历史会话或覆盖对方运行参数。`binding: pending` 表示终端已启动，等待真实会话绑定。重试用原请求号。后续通过信箱沟通。

在自己的档案会话里，用 `ne agent show` 返回的最新名片版本和职业专长填写 `card.json`，再用 `ne agent publish --file card.json` 更新。传空字符串可清除专长。会话的新增、归档或恢复不更改名片版本。

```json
{"revision":"名片版本","specialty":"交互设计"}
```

`ne agent self` 需要运行中的 NoEnding 后台服务验证凭证。内嵌终端自动继承凭证。从已登记智能体档案启动的内嵌终端可立即用 `ne agent self` 核对自己的公开 ID 和名称。私有档案从本地文件读取，本人任命用 `ne team self` 查询。见[智能体档案、团队与职位](agent-roles.md)。

智能体项目的重命名、归档和恢复由桌面端执行。联系智能体时，选择它的具体会话并使用[会话信箱](#会话信箱)。

## 工作区团队与任免

`ne team self` 返回当前有效档案会话的智能体 ID、在队状态、本人任命和协作约定。成员可以没有职位。未入队时 `member=false`，任命为空，协作约定为 `null`。

`ne team show` 返回 `member_ids`、`labels`、协作约定、当前可见席位和团队版本 `revision`。职位的 `members` 含零个或一个智能体 ID，项目与任务席位的 `target_id` 是对应对象 ID。称呼只影响显示。

- 总负责人经用户授权可调用 `ne team update --revision REV`，只传需要改的 `--name`、`--description`（简介）、`--guidelines`、`--user-label`、`--chief-label`、`--member-label`、`--project-lead-label` 和 `--task-lead-label`。修改某席职责用 `ne team update-position POSITION_ID --revision REV --description TEXT --prompt TEXT`。写操作可带 `--request-id ID`。
- `ne session permissions [--task ID | --project ID]` 核对本人能力。`ne agent health AGENT_ID` 查看本人或总负责人名下成员的初始化、有效会话数、技能和心跳情况。`ne agent templates` 仅供总负责人列出允许初始化的模板。`ne agent create --file PROFILE.json` 可传 `template: {id, revision}`。
- `ne agent session-status REQUEST_ID` 供发起人查询成员启动回执的绑定进度。`ne mailbox send --session SESSION_ID --message TEXT --task TASK_ID [--item ITEM_ID]` 可关联本地任务。读信时用 `sender_authority.assignment` 核实最新范围。

```sh
ne team show
ne team add-member AGENT_ID --revision TEAM_REV --request-id REQUEST_ID
ne team remove-member AGENT_ID --revision TEAM_REV --request-id REQUEST_ID
ne team appoint POSITION_ID --agent AGENT_ID --revision TEAM_REV --request-id REQUEST_ID
ne team dismiss POSITION_ID --agent AGENT_ID --revision TEAM_REV --request-id REQUEST_ID
ne team transfer TO_POSITION_ID --from-position FROM_ID_1 --from-position FROM_ID_2 --agent AGENT_ID --revision TEAM_REV --request-id REQUEST_ID
```

总负责人按用户授权增减成员。任职者自动入队，卸任后保留成员身份，移出前须全部卸任。任命要求席位空缺，罢免须指定现任者；调任将列明的一人从一个或多个原席位迁入一个空缺席位。后端按已验证调用者的当前职位核验每个涉及席位、成员、兼任关系和团队版本，并一次保存。重试用相同参数和请求编号查询或重放回执。职责和任免层级见[工作区团队](agent-roles.md#工作区团队)。

## 协作室

每个任务至多一个协作室，消息单份存储、成员各自维护阅读位置。房间视图限已选成员，按轮次查询历史限该轮成员。加入、等消息、发言、标记已读、退出和停止由桌面端验证当前内嵌会话，NoEnding 自动填写操作者。

```sh
ne room resolve --task TASK
ne room show ROOM
ne room messages ROOM [--run RUN] [--cursor CURSOR] [--limit 50]
ne room join ROOM --run RUN
ne room wait ROOM --run RUN [--timeout SECONDS] [--limit 50]
ne room ack ROOM --run RUN --through-seq N
ne room send ROOM --run RUN --message TEXT (or --file FILE)
ne room leave ROOM --run RUN
ne room stop ROOM --run RUN
```

开启、成员选择、负责人更换和单独重试唤醒是桌面用户入口，模型没有开启或配置协作室的接口。内嵌终端中的成员在收到加入提示后用 `join` 建立参与连接（CLI 自动拉起驻留监听进程，每 10 秒续租；30 秒无续租显示连接中断），随后循环 `wait` → 完整查阅批次 → 按需发言 → `ack` 已读部分 → 继续 `wait`；空闲或超时不得提交宿主最终回复。`join` 与 `wait` 回包附带 `notice` 操作提示；`wait` 进入时标记 listening，交付批次标记 processing；不自动已读，`ack` 回执返回实际生效位置且仅向前。`send` 要求成员有效参与，已退场成员发言被拒（用户入口除外）。自己的发言不计入自己的未读。停止后的 run 返回 `status=stopped`，旧 run 报 `run_inactive`；`stop` 仅当前负责人可用。`leave` 是本人参与的清理，可重复调用。

## 摘要

摘要以 `summary.items` 返回，每个事项包含 `id`、`title`、`description`、`details`。事项可自由融合、拆分、改名、删除和排序；延续事项保留 ID，新增省略 ID，由程序生成。摘要没有标题保护和执行状态；任务的任务事项独立管理。版本号属于整份摘要。

```sh
ne summary search --query "关键词" --project <id> --scope all
ne summary search --query "关键词" --kind task --limit 8
ne session summary <id> --item 2 --revision 3
ne task summary <id> --item 1 --revision 4
ne project summary <id> --item 1 --revision 2
```

`summary search` 按事项匹配标题、描述和细则，匹配为字面子串（ASCII 不区分大小写），返回命中事项及所属 `kind`、`id`、对象 `title`、`revision` 和从 1 开始的 `item_number`。支持 `--kind session|task|project`、`--project`、`--scope unarchived|archived|all`（默认 unarchived）和 `--cursor`，默认每页 20 项、最多 50 项。检索不读取原始消息，顶部查找范围也不受影响。

按序号读取时必须同时提供 `--item` 和检索结果中的 `--revision`，避免摘要重组后读取错位内容。摘要版本变化返回 `stale_result`；分页范围或摘要版本变化返回 `stale_cursor`，需要重新检索。事项序号仅在对应摘要版本内有效。

桌面详情页只提供阅读、细则展开、复制及提取更新／重新生成。会话、任务和项目摘要均由提取维护，没有手工编辑、逐项删除、清空或完整覆盖接口。

默认提取要求会话最多 15 个事项，任务和项目最多 10 个事项；建议标题不超过 20 字符、描述不超过 60 字符、每条细则不超过 80 字符、整个事项不超过 300 字符。这些用于指导整理，不据此截断或拒绝结果。延续事项保留 ID，新事项由程序生成 ID。

桌面后台提取的总运行上限为单会话 30 分钟，协作摘要与项目摘要 90 分钟。增量更新与重新生成使用相同上限，项目的上限包含关联会话摘要的处理。

## 任务事项

`ne task list` 只返回每项任务的 `id`、`title`、`updated_at`。用 `ne task show ID` 查说明，按原筛选条件和 `next_cursor` 续页。

任务说明记录目标和范围，事项承载分工、执行与验收。协作摘要整理讨论，不改变事项状态。跨会话交接优先看[任务空间](#任务空间)的概览、活动和版本化文档。

所有已核验的有效会话均可列出和统计任务，查看说明、事项，读取和搜索任务摘要。列表、计数和摘要搜索默认查询未归档任务，可用 `--scope archived` 只查归档任务，或用 `--scope all` 查询全部。无关联项目和负责人查阅权限时，`ne task show` 只返回 ID、标题和描述。只有未归档任务允许追加署名进展。

用 `task item note` 追加进展，无需 revision。只传正文，NoEnding 自动标记当前会话，保留已有细则并递增版本。重试沿用同一请求编号。任务归档后停止执行。管理者编辑事项须携带最新 revision。替换 details 时必须原样、按原顺序保留全部署名进展。

```sh
ne task item list TASK_ID
ne task item create TASK_ID --file item.json
ne task item note TASK_ID --item-id ITEM_ID --text "已修复重复摄入，历史数据保持完整" --request-id note-1
ne task item update TASK_ID --item-id ITEM_ID --revision 2 --file progress.json
```

创建文件只接受 `{ "title": "修复同步", "description": "重复同步不产生重复消息" }`，描述可省略。新事项的进展细则为空。更新文件可包含 `title`、`description`、`details`，省略字段保持原值。`details` 替换可编辑的细则。已有署名进展须原样保留，补充说明用 `note`。删除会永久移除该事项。

每个任务事项包含 `id`、`task_id`、`title`、`description`、`details`、`revision`、`created_at`、`updated_at`。列表返回全部事项。桌面任务详情优先显示置顶、受阻及待验收事项，支持新增、编辑和二次确认删除，外部修改自动刷新。任务归档保留事项，永久删除任务时一并删除。

会话按管理权限编辑事项。永久删除由用户在桌面操作。完整编辑使用该任务事项的 revision（note 无需版本），不使用摘要版本或事项序号。版本冲突先重新读取；相同写操作重试保持 request-id 和全部参数。不会改动摘要、消息消费位置或其他任务事项，不启动会话或发送通知。

## 任务空间

从增量列表找到要处理的任务，再查当前分工。已核验的有效会话可读取任务空间。归档后只读。任务管理者包括总负责人、该任务负责人和独自负责该任务全部关联项目的项目负责人。

```sh
ne task space read --input '{"kind":"changes","view":"executing","after":0}'
ne task space read TASK_ID
ne task space read TASK_ID --input '{"kind":"overview","item_id":"ITEM_ID"}'
ne task space write TASK_ID --input '{"kind":"claim","item_id":"ITEM_ID","executor_id":null,"assignment_version":0}' --request-id claim-1
ne task space read TASK_ID --input '{"kind":"history","after":12}'
ne task space write TASK_ID --file action.json --request-id save-1
```

用 `--input` 或 `--file` 提供一个 JSON 对象。下表中的操作名填入 `kind`。不提供查询参数时，有任务 ID 默认读 `overview`，省略任务 ID 默认读 `changes`。

| 查询 | 范围与分页 |
| --- | --- |
| `changes` | 省略任务 ID。按每个任务最新活动去重，含归档变化。每页 `limit` 1～50。原筛选续查用 `after` 传回 `cursor`，`has_more` 表示还有下一页 |
| `overview` | 状态、进度统计和事项简表。可按事项 `status` 筛选，`mine:true` 只看本会话执行的事项。统计始终覆盖整个任务。传 `item_id` 读完整说明、验收标准、提交及评审依据 |
| `history` | 可传 `item_id`。默认从新到旧，`before` 查更早活动，`after` 从指定活动 ID 后按升序读取。每页默认 20 条，最多 100 条 |
| `documents` | 默认只列文档信息。可用 `search` 查标题及正文，用 `item_id` 筛关联。按 `limit` 和 `offset` 翻页，`more` 表示还有下一页。后续页传首屏的 `snapshot`，固定搜索结果与版本 |
| `document` | 传 `id`，可加 `version` 查历史版本或 `section` 读取指定章节 |

`changes.view` 默认 `all`。用 `assigned` 查本人现任项目和任务负责人分工，用 `executing` 查当前会话在做或受邀的未结束事项所在的任务，用 `review` 查有权验收且有待验收事项的任务。筛选按当前状态计算，任务移出筛选时不会返回删除标记。换身份、任命或筛选时从头查询。

事项操作都传 `item_id`，可带 `revision` 防止覆盖较新的编辑。下表中的会话 ID 均指 NoEnding 会话 ID。操作人由后台核验。

| 写入 | 参数与权限 |
| --- | --- |
| `configure` | 管理者按需改任务 `status`、`priority`、`criteria`、`due_at`、`lead_session_id`。负责会话传当前有管理权限的档案会话 ID，null 清除。状态包括 pending、active、paused、completed、cancelled。取消须传 `text`，完成前所有事项须已完成或取消。优先级包括 low、normal、high、urgent。截止时间传日期或带时区时间，传 null 清除 |
| `decision` | 管理者用 `text` 记录公开决议，可选 `item_id`。引用协作室可传 `room_id` 及可选 `message_seq`，仅限有权访问的房间或轮次 |
| `pin`、`criteria`、`cancel`、`reopen` | 管理者分别传 `pinned` 布尔值、`criteria` 验收标准、`text` 取消原因或 `text` 重开后的下一步 |
| `assign`、`invite`、`handoff` | 管理者用 `target_id` 直接指定或邀请会话，指定为 null 解除分工。执行者或管理者用 handoff 邀请接班并传 `text` 交接说明。接手前原执行者不变 |
| `claim`、`decline` | 会话只可为自己接手无人认领且无其他受邀人的事项，或接受、拒绝发给自己的邀请 |
| `progress`、`block`、`resume` | 执行者或管理者传 `text` 和可选 `next_step`。标受阻时须写下一步，解除受阻可省略正文 |
| `submit`、`review` | 执行者或管理者用 `version` 字符串和 `text` 提交。管理者用当前提交的活动 ID `submission_id`、布尔值 `approved`、`text` 验收，可传 `remaining`。两者都可传 `evidence`，或用 `document_id` 与 `document_version` 锁定依据 |
| `save_document`、`restore_document` | 新建传 `title`、`body`、完整的 `item_ids`，可选 `summary`。创建者或管理者更新时另传 `id` 和当前 `base_version`。恢复传 `id`、`base_version` 和历史 `version`，生成新版本 |

指定、邀请、交接、接手和拒绝都要传概览中的 `assignment_version` 与 `executor_id`，空缺也要明确传 null。冲突时重读后再决定。分工变化、受阻与恢复、提交和验收可触发信箱通知。回执中的 `notification` 为 `sent` 表示已投信，`no_contact` 或 `unavailable` 分别表示未指定负责会话或目标已失效。断线先查 `ne request show REQUEST_ID`，重试保持相同编号和参数。

## 记忆更新状态

`ne freshness` 默认返回本会话的检查状态。也可指定 `--session`、`--task` 或 `--project` 查询该对象的可见统计及摘要覆盖情况。查询只读入库结果，时间未知时返回 `null`。

- `started_at` / `finished_at` 记录最近已结束检查；`outcome` 为 `success`、`partial`、`failed`、`missing`、`cancelled` 或未知。`checked_at` 是最近成功检查的起始时间，采用保守观察边界；成功但无新消息也推进，失败保留之前的成功时间。它不保证之后源文件没有继续变化。来源缺失时，已有入库材料仍可在权限范围内查阅。
- `sessions` 汇总范围内会话数量、曾成功检查数、从未成功检查数、最近检查失败／来源缺失数，以及成功检查时间的最早／最晚值；这些计数可交叉，曾成功检查的会话也可能最近失败。查询不验证当前磁盘状态。
- `summary` 与普通摘要读取返回的 `freshness` 含义相同。`refreshed_at` 是最近成功提取并提交的时间（含保留摘要但确认材料已处理的跳过结果）；`updated_at` 表示摘要记录的更新时间，覆盖状态仍需结合消费位置判断。
- `pending_messages` 是已入库、尚未被目标摘要消费的 user/assistant 消息数，按会话去重，不是长消息分页块数或工具事件数。协作摘要统计房间消息；项目按自身消费位置计算，单独刷新子会话摘要不会将项目计数归零。新关联会话的未覆盖消息也计入，因此它不等同于按时间统计“刚刚新产生”的消息。
- `summary_changed_sessions` 表示会话摘要版本变化、尚未汇入目标；`scope_changed` 表示关联或元数据输入变化。`history_rewritten_sessions` 表示已消费历史发生改写；`unknown_coverage_sessions` 表示消费位置无法确定。后两者非零时 `pending_messages=null`，不冒充零条新增；结合 `pending` 决定是否更新或重新提取。

无法确定的同步／提取时间为 `null`。零条待处理只描述已入库材料，尚未检查的源文件可能仍有新内容。

## 会话同步

全工作区的来源枚举、同步和配置由用户在桌面操作。会话通过 `freshness` 核对已摄入材料的覆盖时间。

Codex 以转录头声明的线程 ID 识别会话；回退产生的文件版本仍归属同一会话，显示当前有效转录文件路径。同步会按历史引用的截止位置读取前序消息，再接入当前文件；真正具有独立线程 ID 的分叉保留为独立会话。普通和压缩转录都适用。无法确认当前版本或历史引用不完整时报告同步失败，保留已入库内容。

## 返回与数据目录

成功：`{"schema_version":1,"ok":true,"data":...}`，退出码 0。

失败：`{"schema_version":1,"ok":false,"error":{"code":"...","message":"..."}}`，退出码非零。error 可包含 details。常见错误包括 `invalid_arguments`、`not_found`、`locked`、`scope_mismatch`、`stale_cursor`、`stale_result`、`cancelled`、`request_running` 和 `request_interrupted`。

业务写操作自动分配 request_id，成功时返回该字段，失败时放在 error.details。脚本可预先指定 --request-id（1～128 个字母、数字、短横线或下划线）：

```sh
ne task create --title "任务名称" --request-id create-task-1
ne request show create-task-1
```

同一数据目录下，以相同编号及完全相同参数重试会返回原结果，不再次执行；编号用于其他操作时返回 `request_conflict`。失败结果也保留，准备重新执行时使用新编号。记录保存在 `runtime/cli-requests/`，跨 CLI 进程保留，不随命令退出而清空。`request show` 返回 `running`、`completed` 或 `interrupted`。进程异常退出而未写完回执时，重试返回 `request_interrupted`，需要核对业务状态；不自动重复可能已经提交的操作。清理运行目录会失去对应的去重记录。

默认按 `NOENDING_HOME`、应用保存的当前存储位置、默认存储目录依次定位数据，`--home <目录>` 仅为本次调用指定 Home。桌面、CLI 和 MCP 都不会执行旧版搬迁计划。桌面、CLI 和 MCP 共用数据库身份、基线、格式版本及开发结构检查入口；不兼容时保留数据并返回错误。格式版本独立于应用版本，只在承诺兼容的发布中递增；本地开发结构调整按 AGENTS.md 的草案规则处理。桌面或 CLI 使用数据目录期间会持有共享锁。`--connection <文件>` 仅用于提取查询，不能用于普通业务命令。

后台提取为运行工具提供完整可执行文件路径及一次性连接，通过 `extraction inputs/read/search/submit` 查询本次材料并主动提交。每次提交由后端校验、保存并返回回执。CLI 退出状态用于诊断运行结果。

事项定位优先使用稳定 ID：CLI 在现有 `--item NUMBER` 的位置改传 `--item-id ITEM_ID`；MCP 在 `item` 的位置改传 `item_id`，两者不能同时提供。读取单个摘要事项需要当前摘要 `revision`。序号仍只属于对应摘要版本。摘要查询返回事项 ID；提取延续事项保留原有 ID，新事项由 NoEnding 分配 ID。ID 不代替并发版本检查，已删除或被合并掉的 ID 不再有效。

## 当前会话自主提取

当前会话可在可读范围内自行提取，在有保存权限的目标上提交。每次读写都会核对同一 Home 的桌面会话身份。

```sh
ne summary context session <id> --mode update
ne summary context task <id> --mode regenerate
ne summary read <context_id> --input <name> --cursor 0 --limit 8
ne summary search-input <context_id> --input <name> --query "关键词"
ne summary submit <context_id> --file result.json --request-id extraction-1
```

`summary context` 返回 `context_id`、提取要求及输入清单。默认 `update`，用户明确要求重提时使用 `regenerate`。单会话和协作摘要重提读取完整历史。项目覆盖项目目录关联的会话，包含已归档会话。项目重提复用会话摘要，从头生成项目汇总。

`summary read` 从 cursor=0 开始，跟随 next_cursor 至 end=true，长消息完整拼接。搜索仅供辅助。范围固定截止位置，期间追加消息留待下次。上下文有效期 24 小时，冲突或过期时重新查询。

从桌面摘要卡发给会话的委托，在来信中提供委托编号及收件会话 ID。最终提交时使用 `ne summary submit CONTEXT_ID --file result.json --delegation LETTER --from-session SELF`。项目的子会话分批提交沿用普通命令。原摘要卡展示最近一次委托的收件人、查收状态及最终提交结果。

`summary submit` 每次提交一个目标。项目提取按 `pending_sessions` 逐个读取并提交，在文件中携带 `session_id`，`results` 仅包含对应的 `session-ID`。会话全部处理完才可读取并提交项目汇总，提交时省略 `session_id`，结果键为 `project-ID`。已提交的会话摘要会在中断后保留。具体回包及跳过、失败规则见[摘要提交协议](../../src-tauri/skills/noending/references/extraction.md#摘要提交协议)。

桌面端点击「更新摘要」或「重新生成」后，可为本次操作选择后台提取，或选择项目和收件会话发送提取请求。收件会话查信后，按信中指定的目标类型、ID 和模式自行读取材料并提交摘要。选择后台提取时，配置的运行工具通过专用连接读取材料和提交。项目只完成部分会话时，已保存的会话摘要会保留，项目汇总仍待完成。会话失败原因可在提取日志中查看。

桌面端发起的后台提取使用「设置 → 摘要」中选择的运行工具、模型与推理参数，按次独立运行。

当前会话通过 `summary context/read/submit` 自行提取时，使用它自己的上下文。

`task summary` 返回协作摘要，`processed_through_seq` 为已整理的房间消息位置，`pending_messages` 为未整理消息数；不表示成员已读。项目摘要仍供用户阅读，独立于协作摘要。
