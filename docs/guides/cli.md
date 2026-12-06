# NoEnding CLI

数据命令独立打开 NoEnding 数据库，复用桌面应用的业务模块，无需启动桌面应用；会话终端控制需同一 Home 的桌面应用正在运行。普通命令完成后退出，不自动扫描会话、技能或项目；协作室 `room join` 会维持本次参与的心跳进程，退出参与或协作停止后结束。`ne` 是短命令，`noending` 保留完整名称，子命令不使用缩写。输出为 JSON，日志不写入标准输出。

会话也可以使用 `ne mcp serve [--home PATH]` 启动 stdio MCP 服务，直接调用同一业务能力。该服务保持连接期间运行，标准输出专供 MCP 协议；配置及工具见 [MCP 使用说明](mcp.md)。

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

统一入口按请求选择产品帮助、智能体档案、记忆检索、任务管理、会话信箱和摘要提取参考，共用身份发现、访问入口及写入规则。检索不自动创建任务、发信或刷新摘要。终端控制、`ne agent self` 和智能体相关信箱操作需要同一 Home 的桌面端在线。

内置技能的 `references/access.json` 提供固定到当前 Home 的 CLI 绝对路径，入口随技能分发，不修改全局 PATH，也不自动配置 MCP。该入口已带 `--home`，调用时不重复追加；独立安装的普通 `ne` 命令仍可按本文方式选择 Home。已有 MCP 连接应核对 `status.home` 与技能 Home 一致。

应用更新只维护内置定义、操作参考及访问入口，保留其他支持文件；项目／用户级停用和删除源文件的卸载不会在重启时被恢复。存储位置变更后保留现有技能源和加载链接，更新它们访问的 Home。同名、未经应用管理的目录会保留，不自动覆盖。

通过 NoEnding 新建或继续的终端会话，默认使用各自的完全访问模式：Codex 使用 `--dangerously-bypass-approvals-and-sandbox`；Claude Code 使用 `--dangerously-skip-permissions`，并在支持沙箱的非 Windows 平台通过本次启动的 `--settings` 关闭沙箱；Antigravity 使用 `--dangerously-skip-permissions --sandbox=false`。Pi 原生按当前系统账户权限执行工具，无需额外权限参数。这些启动参数适用于本次终端会话。后台摘要提取采用独立的权限策略。

参数依据：[Codex CLI](https://developers.openai.com/codex/cli/reference)、[Claude Code CLI](https://code.claude.com/docs/en/cli-reference) 与[沙箱说明](https://code.claude.com/docs/en/sandboxing)、[Antigravity CLI 权限](https://www.antigravity.google/docs/permissions?tab=cli)、[Pi 安全模型](https://github.com/earendil-works/pi/blob/main/packages/coding-agent/docs/security.md)。

## 查询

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

各命令支持 `--help`。列表支持 `--cursor` 和 `--limit`，默认每页 20 项、最多 50 项，按 ID 排序；会话和任务默认查询未归档项，也可选择 `archived` 或 `all`。

`count` 使用对应列表的筛选条件，一次返回完整的 `count` 和统计范围 `scope`。项目总数包含智能体项目，`agent_count` 单列同一范围内的智能体项目数。

三个列表的 --title 按标题或项目名称作不区分 ASCII 大小写的子串匹配，`%` 和 `_` 按原文匹配。--path 为绝对工作路径，匹配会话工作目录、任务关联目录或项目任一目录；不递归包含子目录。

`ne search` 跨会话搜索标题、关联背景和当前历史消息，复用 FTS5 及无匹配时的字面子串回退。支持 --project、--tool 和 --scope（默认 unarchived）。返回 session_id，消息命中还包含 message_id 对应的 ref_id 和当前 sequence，可用 session messages --from/--to 读取上下文。分页按相关度及稳定 ID 排序，使用 next_cursor 时保持过滤条件。搜索结果随数据库变化，不是固定快照；阅读固定消息历史仍使用下面的消息分页。

`session messages` 默认返回最近 8 条已同步消息，可用 `--limit` 指定每页条数（1～50）。每页内按消息编号从旧到新排列，下一页是更早的消息。指定 `--from` 或 `--to` 时，按编号范围从旧到新分页，包含指定端点。未指定的起点和终点分别是 1 和查询时的最新编号。提供当前 Home 中的 NoEnding 会话 ID 即可查询。

`data.messages` 中每条消息有 `sequence`（当前编号）、`message_id`、`role`、`timestamp` 和 `content`。正文每次最多返回 2,000 个 Unicode 字符。出现 `truncated=true` 时，使用 `--content-cursor` 传入该条的 `next_content_cursor`，从 `data.message.content` 继续拼接，直到 `next_content_cursor` 为 null。

使用 `--cursor` 传入 `data.next_cursor` 时只需保留会话 ID，范围、筛选和页大小随游标延续。一次分页固定查询截止编号（`data.through_sequence`），历史改写使已有游标返回 `stale_cursor`。会话内搜索按大小写敏感的子串匹配完整消息，`data.items` 返回命中编号及 `snippet`。用命中编号通过 `messages --from N --to N` 读取正文，调整两端编号可查看上下文。

## 定位当前项目

`ne project resolve` 使用命令进程的当前目录，`--path` 可指定其他已存在的绝对目录。依次匹配当前目录和最近的已登记父目录；相同物理目录的路径别名也可识别，不修改数据库里的路径标识。遇到独立 Git 仓库边界时不继续归入外层项目；未登记的 worktree 可通过已有 Git common dir 身份找到项目，不按项目名称或远程 URL 猜测。

返回 `found`、`query_path`、`project`、`matched_path`、`matched_by` 和 `reason`。`matched_by` 为 `exact_path`、`physical_path`、`ancestor_path` 或 `git_family`。项目包含归档状态，已归档项目也可定位。未匹配时 `found=false`，包括未登记、未知仓库边界或物理路径映射到多个不同项目等情况；不存在的目录返回参数错误。查询不注册目录、创建项目、发现并摄入会话或改写归属，需要注册时显式执行 `ne path register`。命中登记的智能体档案目录时，返回 `agent.id` 和 `agent.archive_directory`。智能体标识来自档案目录 UUID，项目和任务操作仍使用各自的 ID。

## 运行工具可用性与提取配置

用 `ne runtime list` 查看 Codex 等运行工具。会话和摘要相关命令通过 `--tool` 指定运行工具。要查找有长期身份和信箱的智能体，请用 `ne agent list`。

```sh
ne runtime list
ne summary config show
ne summary config set --tool codex --model gpt-6-luna --effort high
ne summary config set --tool pi --provider lmstudio --model local-model
ne summary config set --model ""
ne summary config set --tool none
```

`runtime list` 单独查询当前机器，返回各运行工具的 `supports_cli`、`cli_available`、可执行文件路径、可读取的版本、`supports_extraction` 和可覆盖的运行字段。`supports_cli` 表示 NoEnding 提供可调用的 CLI 入口；有些适配器仅摄入历史，不提供这个入口。`cli_available` 仅表示本机找到可执行文件，不证明已登录、模型可用或远程请求会成功；查询只做本地版本探测，不调用模型，不改写检测缓存或提取配置。

`summary config show/set` 对应设置页的独立后台提取配置。`set` 只修改提供的字段；切换运行工具时先清除旧运行工具的运行参数，再应用本次参数，同一运行工具的别名不视为切换。模型、provider 和 effort 传空字符串恢复运行工具默认值。`--tool none` 停用独立后台提取，且不能同时设置非空运行参数。独立提取支持 Codex、Claude Code、Pi 和 Antigravity（`agy`），参数字段遵守各自能力约束。允许预先保存尚未安装的运行工具配置，不自动选择其他运行工具；实际提取仍会重新检查 CLI 并报告调用结果。保存配置本身不触发同步或提取。

Antigravity 后台提取使用已登录的 `agy`，通过其终端沙箱调用 NoEnding CLI。平台要求见 [Antigravity CLI 沙箱说明](https://antigravity.google/docs/sandbox?tab=cli)。

`session resolve --tool TOOL --native-id NATIVE_ID` 按运行工具与原生主会话／线程 ID 精确查询当前 Home，包含已归档会话。返回 `id`（NoEnding 会话 ID）、`native_id`、`tool`、标题、项目 `project_id` 及会话时间等元数据；后续查询、写入及 `--from-session` 使用返回的 `id`。运行工具名称与 `runtime list` 一致，接受已有别名，例如 `claude`。

此查询无需桌面在线，不扫描、不启动终端，也不自动同步；尚未摄入或 Home 不匹配时返回 `not_found`。应由调用方明确传入自己的原生身份，不读取 MCP 服务进程的会话环境来猜测调用者，也不按目录、标题或最新活动推断。Codex 使用线程 ID，文件名中回退版本的后缀 ID 不是独立会话身份；内部子智能体 的 ID 不自动映射为主会话。

## 编辑与归档

```sh
ne task create --title "任务名称" --description "说明" --project <项目id>
ne task update <任务id> --title "新标题"
ne task update <任务id> --description "新说明"
ne task archive <任务id>
ne task unarchive <任务id>
ne session archive <会话id>
ne session unarchive <会话id>
ne project rename <项目id> --name "新名称"
ne project archive <项目id>
ne project unarchive <项目id>
ne path register --path /absolute/existing/directory
ne task project list <任务id>
ne task project set <任务id> --project <项目id1> --project <项目id2>
```

任务创建可重复传入 `--project` 关联多个已有项目。

task update 只更改提供的字段，保留归档状态及关联。至少提供 title 或 description，可同时提供；标题不能为空，`--description ""` 清空说明。任务及项目改名同步更新搜索索引，项目名称会标记为用户自定义，不被后续自动命名覆盖。

archive/unarchive 复用界面的归档规则，保留摘要、历史消息和目录关联。归档任务会停止正在进行的协作。归档会话不能通过应用继续。会话重复执行相同状态的转换会被拒绝；脚本重试使用同一个 request_id 获取原结果。

path register 要求目录已存在且为绝对路径，不创建磁盘目录，也不扫描摄入目录下的会话。项目按目录和 Git/worktree 规则派生。task project set 替换任务的完整项目列表，空列表解除所有项目关联。任务的 --path 查询匹配其关联项目当前的所有目录。

桌面应用运行时会观察这些写操作的数据库提交并刷新。CLI 不提供原始消息编辑、原生会话标题改写、项目身份修改或永久删除。

## 会话终端控制

这些命令需要同一 Home 的桌面应用运行，只控制 NoEnding 内嵌终端：

```sh
ne session new --tool codex --cwd /absolute/project --message "开始工作"
ne session new --tool pi --cwd /absolute/project --file prompt.txt
ne session identity
ne session terminals --session SESSION_ID
```

可用 `--model`、`--provider`、`--effort` 覆盖运行参数。省略消息只打开 TUI。新建先返回终端 ID、`session_id=null` 和 `binding=pending`；原生会话被摄入后通过 terminals 查询实际绑定，不猜测 ID。一个会话最多一个有效的 NoEnding 运行终端。

`ne session identity` 只查询当前命令继承的 NoEnding 终端身份，返回 `data.session_id`，不接收显式身份参数，不需要自行读取环境变量或筛选终端列表。缺少终端上下文返回 `terminal_context_missing`，外部会话再用宿主提供的原生 ID 执行 `session resolve`；尚未绑定返回 `sender_unbound`，等待摄入后重试。桌面不可用返回 `desktop_unavailable`，终端失效返回 `sender_unavailable`，不回退到其他会话。此查询不启动、同步或修改会话，也不需要请求编号。

## 会话信箱

所有会话都能收信，包括来自无终端入口的工具的会话。信箱持久化，数据命令无需桌面运行：

```sh
ne session resolve --tool codex --native-id NATIVE_ID
ne mailbox send --session RECIPIENT --from-session SELF --file message.txt --request-id unique-id
# 可选请求立即通知；省略或 false 时遵循普通自动查信提醒规则
ne mailbox send --session RECIPIENT --from-session SELF --message "请查收新的信息" --notify-immediately true
ne mailbox list --session SELF --state unread --limit 50
ne mailbox read --session SELF --message-id MESSAGE_ID
ne mailbox mark --session SELF --message-id MESSAGE_ID --revision N --state read --from-session SELF
ne mailbox wait --session SELF [--timeout SECONDS] [--limit 50]
```

`list` 可用 `unread|read|all`，返回 `items`、`total`、`unread` 和 `next_cursor`；total 和 unread 分别统计整个信箱的全部及未读消息，不受筛选和分页影响。后续页保持筛选并传 `--cursor`。读取不会自动已读，标记必须提供真正读到的 revision，冲突时重读。改回未读使用 `--state unread`。已读只代表查阅，不代表完成任务。

`wait` 在没有未读时由服务端持续等待，不返回周期性空结果：调用时已有未读立即返回 `status=messages`，否则等到新消息、取消、会话删除（`not_found`）或可选 `--timeout` 到期（`status=timeout`）。返回体与 `list` 的未读分页同构；等待、返回和取消都不改动已读状态，继续分页用 `list --cursor`，随后显式标记。等待跨进程可用、无需桌面运行，也不阻塞其他进程写信。宿主工具超时属于客户端限制：需要与宿主时限对齐时传入 `--timeout`，收到 `timeout` 视为继续等待，可再次调用；只有用户明确要求持续监听时才循环等待，普通查信不自动进入永久监听。

发件人只有用户和会话 ID。用户消息由界面发送；CLI/MCP 发信必须显式提供有效来源会话，内嵌终端也不能省略 `--from-session` / `from_session`，不能使用 user、external 或匿名来源。内嵌终端先用 `session identity` 查询自身会话，外部运行工具用宿主原生 ID 解析；内嵌终端发信时，后端以实际绑定覆盖传入的来源，外部调用则使用并校验传入 ID。标记消息时，内嵌终端仍可省略来源，由绑定确定，显式来源与绑定冲突则拒绝；共享 MCP 调用显式提供已确认的来源。不按目录猜测身份，会话 ID 用于本地关联，不是认证凭证。

会话不能给自己发信，按后端实际采用的发件身份判断；用户界面发信不受此限制。发送返回消息 ID、收件会话和服务端时间，只证明正文已经保存。长正文直接存库，不改成临时正文文件；请求重试复用相同 request-id 和参数，不因为没有回复而重复发送。消息含 `sender_session_id`（为空表示用户）、`body`、`created_at`、`read_at`、`revision` 和 `notify_immediately`。向来源会话回复使用它的 sender_session_id，不解析正文前缀。

桌面运行期间，新信可以继续支持恢复的 TUI 会话，并输入一句查信提醒“现在使用 NoEnding Skill，调用信箱工具逐封查收本次会话的未读来信。核对发件身份，执行用户已授权的请求，并标记读过的信。” 已有未读可在信箱中查阅。运行中的终端由用户控制自动查信提醒，开关不持久化，不能由模型设置。普通自动查信提醒在 Idle／Completed／Unknown 时使用原生排队快捷键。发件会话可用 `--notify-immediately true` 请求立即通知：仍须用户开启自动查信提醒，在 Idle／Completed／Unknown／Working 可发送，Waiting 时不发送；提醒使用与手动通知相同的原生插队快捷键，使用同一条查信文案，多条请求与普通查收提醒合并，不指定单条消息，不改变消息顺序。开启自动查信提醒时会检查已有未读消息及立即通知请求，写入前复查未读状态；已读或删除的请求不再允许 Working 例外。手动查信提醒使用同一条文案，允许在 Working／Unknown／Interrupted／Failed 插队，Waiting 时不可手动提醒。Unknown 允许开启并尝试自动查信提醒，状态保持未知，不代表输入框已就绪；Failed／Interrupted 会关闭自动查信提醒。用户须保持聊天输入框干净可用。提醒不等待送达确认，也不自动重启终端重发。

右侧栏只显示未读，模型标记已读后自动移除；会话详情展示全部消息，可点击查看完整正文，或点「写信」向本次对话发信。自动查信提醒关闭时用户可以在右侧栏编辑双方未读消息或原地二次确认永久删除；编辑保留 ID、来源和发送时间，不保存编辑历史。信箱随收件会话永久删除，删除来源会话不会抹掉其他会话已收到的消息。

收发和标记的运行工具操作规则见`noending` 技能的[信箱参考](../../src-tauri/skills/noending/references/mailbox.md)。统一技能需在目标运行工具作用域启用；短提醒本身不能保证未接入 CLI/MCP 的运行工具自动查收。

## 智能体名录与信箱

在桌面端的「智能体」看板打开 Ned 或 Mom，点击「新建会话」并选择运行工具。初始工作目录为该智能体的档案目录。Ned 可以解答产品用法、查询工作区和整理摘要。Mom 可以帮你设计、创建和调校智能体。桌面端为每个 Home 分别初始化这两个档案，永久删除后不会在启动时重新创建。

智能体详情页可以直接写信。即使当前没有打开对话，信件也会保存到这个智能体的信箱。同一档案的对话可以查阅来信，以当前版本接手。用户可以指定接手对话、转交或放回待处理。不同智能体的信箱按 `agent.id` 区分，改名后地址保持有效。

```sh
ne agent create --name "交付协调员"
ne agent create --file profile.json --request-id create-reviewer
ne agent role add AGENT_ID --file role.json --request-id add-reviewer-role
ne agent list
ne agent list --name "协调"
ne agent show AGENT_ID
ne agent self
ne agent-mailbox send --agent AGENT_ID --message "请核对交付"
ne agent-mailbox list --state pending
ne agent-mailbox claim --message-id LETTER_ID --revision N
```

创建时选用 `--name` 或 `--file`。文件是 UTF-8 JSON，例如：

```json
{"name":"验收员","intro":"我可以帮你核对交付。","soul_md":"先给结论，再列依据。"}
```

仅名称必填。成功返回公开的 `id` 和 `name`，同名智能体有独立 ID。重试时使用原请求编号和相同内容。创建可以离线完成，档案使用默认运行指南和 NoEnding Skill。

使用创建回执或名录中的公开 ID 给未归档的智能体添加个人职位。每次添加一项，给每项分配独立的请求编号，重试时沿用该项的编号和内容。成功返回 `role_id`。`role.json` 只需填写职位名称，也可提供简介和提示词。

```json
{"name":"验收审阅","description":"核对交付证据","prompt":"从验收条件逐项检查。"}
```

`ne agent list` 返回同一 Home 内未归档智能体的 `id` 和 `name`。`--name` 按名称片段匹配，忽略大小写，重名的匹配结果都会返回。用返回的 ID 投递，或通过 `ne agent show` 查阅公开名片和自我介绍。名录和名片无需会话凭证。

`ne agent self` 和信箱操作需要运行中的 NoEnding 桌面端验证凭证。内嵌终端自动继承凭证。从已登记智能体档案启动的内嵌终端可立即用 `ne agent self` 核对自己的公开 ID 和名称。内嵌和外置会话从本地文件读取私有档案和职位，具体位置见[智能体档案、团队与职位](agent-roles.md)。

收发信需要终端绑定实际会话，旧的 `--from-session` 参数只用于核对。读或处理智能体来信时默认使用自己的智能体 ID。兼容的 `--agent` 参数也必须指向同一智能体。智能体档案对话使用普通会话信箱时，同样验证会话身份。

CLI 和 MCP 的智能体信箱写入回执按来源会话隔离。在同一会话中查询 `request show` 或重试写入。来信和投递回执可以包含 `sender_agent_id`，发件对话属于某个智能体时，用它给该智能体回信。智能体项目的重命名、归档和恢复由桌面端执行。

`read` 查看正文和版本，`mark-read` 确认查阅，`release` 放回待处理，`complete` 标为已处理。写入需要实际读取到的 `revision`，同一操作重试可沿用 `--request-id`。本阶段由智能体对话主动查阅。发给特定对话的信与协作邀请仍使用会话地址。

## 协作室

每个任务至多一个协作室，消息单份存储、成员各自维护阅读位置。查询不需要桌面：

```sh
ne room resolve --task TASK
ne room show ROOM
ne room messages ROOM [--run RUN] [--cursor CURSOR] [--limit 50]
ne room join ROOM --run RUN --from-session SELF
ne room wait ROOM --run RUN --from-session SELF [--timeout SECONDS] [--limit 50]
ne room ack ROOM --run RUN --from-session SELF --through-seq N
ne room send ROOM --run RUN --from-session SELF --message TEXT (or --file FILE)
ne room leave ROOM --run RUN --from-session SELF
ne room stop ROOM --run RUN --from-session SELF
```

开启、成员选择、负责人更换和单独重试唤醒是桌面用户入口，模型没有开启或配置协作室的接口。成员模型在收到加入提示后用 `join` 建立参与连接（CLI 自动拉起驻留监听进程，每 10 秒续租；30 秒无续租显示连接中断），随后循环 `wait` → 完整查阅批次 → 按需发言 → `ack` 已读部分 → 继续 `wait`；空闲或超时不得提交宿主最终回复。`join` 与 `wait` 回包附带 `notice` 操作提示；`wait` 进入时标记 listening，交付批次标记 processing；不自动已读，`ack` 回执返回实际生效位置且仅向前。`send` 要求成员有效参与，已退场成员发言被拒（用户入口除外）。自己的发言不计入自己的未读。停止后的 run 返回 `status=stopped`，旧 run 报 `run_inactive`；`stop` 仅当前负责人可用。`leave` 是本人参与的清理，可重复调用。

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

任务描述仍为一个可由用户编辑的文本字段，按“目标：”“现状：”两段组织，每段通常一两句，整体建议不超过 300 字符。目标说明问题和预期结果，必要的范围与验收要求融入其中；现状说明已核实的整体阶段、主要缺口或关键阻碍。会话按用户明确要求调整目标，在重要阶段变化时融合更新现状，保留用户确定的要求，不逐轮追加。任务事项保存实际进展、验证结果和待解决的问题。协作摘要保存该任务协作室的重要共识、原因、依赖和交接背景。任务事项仅作提取背景，保持独立存储，摘要提取不会改变它们或成员已读位置。需要长期稳定保留的执行要求写入描述或任务事项。

追加单条进展使用 `task item note`，无需读取后重写全部细则，也无需 revision。后端在当前值上事务性追加，保留已有细则并递增事项版本。重试沿用同一 request_id，避免重复追加；需要融合、修正或精简整份进展时，读取最新细则和 revision 后用 update 替换。追加不自动整理重复内容，不将一条新记录误作完整细则提交。

```sh
ne task item list TASK_ID
ne task item create TASK_ID --file item.json
ne task item note TASK_ID --item-id ITEM_ID --text "已修复重复摄入，历史数据保持完整" --request-id note-1
ne task item update TASK_ID --item-id ITEM_ID --revision 2 --file progress.json
ne task item delete TASK_ID --item-id ITEM_ID --revision 3
```

创建文件只接受 `{ "title": "修复同步", "description": "重复同步不产生重复消息" }`，描述可省略。新事项的进展细则为空。更新文件可包含 `title`、`description`、`details`，省略字段保持原值。`details` 替换该事项的全部进展细则。删除会永久移除该事项。

每个任务事项包含 `id`、`task_id`、`title`、`description`、`details`、`revision`、`created_at`、`updated_at`。列表返回全部事项。桌面任务详情按最近更新排序，支持新增、编辑和二次确认删除，外部修改自动刷新。任务归档保留事项，永久删除任务时一并删除。

完整编辑和删除使用该任务事项的 revision（note 无需版本），不使用摘要版本或事项序号。版本冲突先重新读取；相同写操作重试保持 request-id 和全部参数。不会改动摘要、消息消费位置或其他任务事项，不启动会话或发送通知。

## 记忆更新状态

`ne freshness` 读取全部已登记来源和本机已入库会话的检查状态；`--session`、`--task`、`--project` 三选一，查询对应范围及摘要覆盖。查询不扫描文件、不调用模型，包含已归档会话。项目返回所有来源的扫描状态，因为新会话可能来自尚无该项目记录的运行工具；会话返回自身所属来源。任务范围返回协作摘要覆盖。未登记来源的会话仍可查询单会话状态。

- `all_sources` 是最近一次全部来源同步的观察；`sources[].check` 是各来源扫描状态；`session_check` 只在单会话查询中提供。单会话同步不更新来源或全部来源时间，单来源同步不更新全部来源时间。
- `started_at` / `finished_at` 记录最近已结束检查；`outcome` 为 `success`、`partial`、`failed`、`missing`、`cancelled` 或未知。`checked_at` 是最近成功检查的起始时间，采用保守观察边界；成功但无新消息也推进，失败保留之前的成功时间。它不保证之后源文件没有继续变化。未安装运行工具的默认路径可显示 `missing`，全部来源因此可为 `partial`，不代表已经摄入的数据丢失。
- `sessions` 汇总范围内会话数量、曾成功检查数、从未成功检查数、最近检查失败／来源缺失数，以及成功检查时间的最早／最晚值；这些计数可交叉，曾成功检查的会话也可能最近失败。查询不验证当前磁盘状态。
- `summary` 与普通摘要读取返回的 `freshness` 含义相同。`refreshed_at` 是最近成功提取并提交的时间（含保留摘要但确认材料已处理的跳过结果）；`updated_at` 表示摘要记录的更新时间，覆盖状态仍需结合消费位置判断。
- `pending_messages` 是已入库、尚未被目标摘要消费的 user/assistant 消息数，按会话去重，不是长消息分页块数或工具事件数。协作摘要统计房间消息；项目按自身消费位置计算，单独刷新子会话摘要不会将项目计数归零。新关联会话的未覆盖消息也计入，因此它不等同于按时间统计“刚刚新产生”的消息。
- `summary_changed_sessions` 表示会话摘要版本变化、尚未汇入目标；`scope_changed` 表示关联或元数据输入变化。`history_rewritten_sessions` 表示已消费历史发生改写；`unknown_coverage_sessions` 表示消费位置无法确定。后两者非零时 `pending_messages=null`，不冒充零条新增；结合 `pending` 决定是否更新或重新提取。

无法确定的同步／提取时间为 `null`。零条待处理只描述已入库材料，尚未检查的源文件可能仍有新内容。

## 会话同步

查询只读取已入库的数据。需要读取源文件中的最新消息时，显式调用：

```sh
ne source list
ne sync
ne sync --source <来源id>
ne sync --session <会话id>
```

`sync` 增量同步全部已注册来源，`--source` 只同步指定来源，`--session` 只刷新指定会话，后二者互斥。命令等待同步完成，返回 `discovered`、`messages` 和 `failures`；全部来源有部分失败时返回 `sync_partial_failure`，统计放在 `error.details` 中。同步不触发摘要提取。桌面同时运行时会观察数据库提交并刷新显示。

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

默认按 `NOENDING_HOME`、应用保存的当前存储位置、默认存储目录依次定位数据，`--home <目录>` 可明确指定 Home；待迁移位置由桌面启动处理，CLI 不执行目录搬迁。桌面、CLI 和 MCP 共用数据库身份、基线、格式版本及开发结构检查入口；不兼容时保留数据并返回错误。格式版本独立于应用版本，只在承诺兼容的发布中递增；本地开发结构调整按 AGENTS.md 的草案规则处理。桌面或 CLI 使用数据目录期间会持有共享锁，目录迁移必须等待这些进程释放访问。`--connection <文件>` 仅用于提取查询，不能用于普通业务命令。

后台提取为运行工具提供完整可执行文件路径及一次性连接，通过 `extraction inputs/read/search/submit` 查询本次材料并主动提交。每次提交由后端校验、保存并返回回执。CLI 退出状态用于诊断运行结果。

事项定位优先使用稳定 ID：CLI 在现有 `--item NUMBER` 的位置改传 `--item-id ITEM_ID`；MCP 在 `item` 的位置改传 `item_id`，两者不能同时提供。读取单个摘要事项需要当前摘要 `revision`。序号仍只属于对应摘要版本。摘要查询返回事项 ID；提取延续事项保留原有 ID，新事项由 NoEnding 分配 ID。ID 不代替并发版本检查，已删除或被合并掉的 ID 不再有效。

## 当前会话自主提取

启用 `noending` 后，当前会话可自行完成提取，不调用设置中的其他运行工具，桌面应用无需运行：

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

`summary submit` 每次提交一个目标。项目提取按 `pending_sessions` 逐个读取并提交，在文件中携带 `session_id`，`results` 仅包含对应的 `session-ID`。会话全部处理完才可读取并提交项目汇总，提交时省略 `session_id`，结果键为 `project-ID`。已提交的会话摘要会在中断后保留。具体回包及跳过、失败规则见[摘要提交协议](../../src-tauri/skills/noending/references/extraction-protocol.md)。

桌面端点击「更新摘要」或「重新生成」后，可为本次操作选择后台提取，或选择项目和收件会话发送提取请求。收件会话查信后，按信中指定的目标类型、ID 和模式自行读取材料并提交摘要。选择后台提取时，配置的运行工具通过专用连接读取材料和提交。项目只完成部分会话时，已保存的会话摘要会保留，项目汇总仍待完成。会话失败原因可在提取日志中查看。

桌面端发起的后台提取使用「设置 → 摘要」中选择的运行工具、模型与推理参数，按次独立运行。

当前会话通过 `summary context/read/submit` 自行提取时，使用它自己的上下文。

`task summary` 返回协作摘要，`processed_through_seq` 为已整理的房间消息位置，`pending_messages` 为未整理消息数；不表示成员已读。项目摘要仍供用户阅读，独立于协作摘要。
