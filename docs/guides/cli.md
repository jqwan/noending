# NoEnding CLI

`ne` 和 `noending` 是同一套命令。CLI 用于本机管理、排查故障和启动 MCP。信箱、唤醒、任务、项目、会话调度、历史、摘要和定时指令通过 [MCP](mcp.md) 调用。独立 shell 不继承会话身份。

| 命令 | 用途 |
| --- | --- |
| `ne dev-schema [变更子句…]` | 在内存中预演[开发库转换](../development/storage.md#开发构建间的转换)，返回构建自带的定义指纹、变更前后对象摘要和内嵌方案。不能查询或修改已有库 |
| `ne status` | 查看工作区、版本和接入信息 |
| `ne service status [--watch]` | 查询或持续观察后台 |
| `ne service start`、`stop`、`restart` | 管理本机后台 |
| `ne runtime list` | 检查运行工具 |
| `ne session identity` | 核对当前终端绑定的会话 |
| `ne session permissions [--project ID] [--task ID]` | 核对当前会话的权限 |
| `ne guide [PAGE]` | 查看内置指南 |
| `ne mcp serve [--home PATH]` | 为宿主启动 stdio MCP 服务 |
| `ne cli --help` | 查看安装、检查、更新和卸载命令 |

普通命令完成后退出，不自动扫描会话或项目。输出为 JSON，失败时 `ok=false` 且退出码非零。用 `ne <命令> --help` 查看参数。

宿主使用 `ne mcp serve [--home PATH]` 启动 stdio MCP 服务。该服务保持连接期间运行，标准输出专供 MCP 协议；配置及工具见 [MCP 使用说明](mcp.md)。

## 后台命令

执行 `ne service status` 查看进程和内嵌终端数量，使用 `ne service start` 静默启动，使用 `ne service stop` 或 `ne service restart` 停止或重启。独立 shell 不会自动启动后台。已接入的外部会话通过受管 MCP 调用业务接口时可按需唤醒。`ne status` 检查工作区接入，不能用它判断后台是否运行。

外部会话可使用全部四个命令。内嵌终端只能查询后台状态。停止和重启会结束内嵌终端。工作和等待输入的会话在下次启动时接续。终端正在启动或写入消息时返回 `service_busy`。等待输入、状态未知、草稿和排队消息不阻止操作。详见[后台运行](background.md#从终端管理)。

## 安装

桌面开发直接使用 `pnpm tauri dev`。调试构建的工作区入口使用当前运行的程序执行 CLI，不依赖同目录中可能残留的旧 `ne` / `ne.exe`。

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

## 内置指南

`ne guide` 显示指南目录。`ne guide tasks`、`ne guide memory` 和 `ne guide extraction` 分别查看协作、回顾和摘要提取流程。只接受内置页名，读取指南无需后台，不会读取工作区数据。CLI 与 MCP 的 `workspace_tools` 提供同一份指南。

[官方插件](packages.md#noending-官方插件)保留三个手动快捷指令和工作区 CLI 入口。包内的 `bin/ne` 或 `bin/ne.cmd` 已绑定工作区，不要重复追加 `--home`。使用独立安装的命令时用 `ne status` 核对 Home。信箱和业务操作通过 MCP 访问。内嵌终端通过桌面连接核验会话，受管外部连接器可以唤醒后台。主窗口可以关闭。

## 内嵌终端

内嵌终端受[终端文件权限](agents.md#终端文件权限)和运行工具自身的访问设置约束。内嵌终端中的 `ne` 和 MCP 通过桌面端的本地连接访问工作区，桌面端逐次核验会话身份和当前操作权限。

在 macOS 和 Windows 上，内嵌终端默认信任当前工作区已登记的未归档项目目录和智能体本人的档案目录。自动发现的项目也适用。Codex、Claude Code、Pi、Antigravity 可以在启动时加载这些目录的项目配置和扩展。重装或切换版本后，使用原数据目录即可沿用。此规则只适用于登记目录本身，未单独登记的子目录不会继承它。访问其他普通目录的文件无需登记目录。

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

## 运行工具可用性

```sh
ne runtime list
```

`runtime list` 单独查询当前机器，返回各运行工具的 `supports_cli`、`cli_available`、可执行文件路径、可读取的版本 和可覆盖的运行字段。`supports_cli` 表示 NoEnding 提供可调用的 CLI 入口；有些适配器仅摄入历史，不提供这个入口。`cli_available` 仅表示本机找到可执行文件，不证明已登录、模型可用或远程请求会成功；查询只做本地版本探测，不调用模型，不改写检测缓存。

## 会话信箱

已核验的会话通过 [MCP 信箱](mcp.md#会话控制与信箱)收发信件。收到 📩 时直接调用 `mailbox_receive {request_id}` 查收正文。

[后台服务](background.md)运行时，来信会优先通知已经在用的会话。

- 已有内嵌终端时，沿用该终端的托管设置。
- macOS 和 Windows 的内嵌 Codex 必须支持本地 App Server。若启动前无法确认支持，NoEnding 会停止启动并提示检查安装或升级 Codex CLI。Windows 上由 Codex 自行分配仅本机可达的端口，NoEnding 按终端认证并核对服务进程。外部 Codex CLI 使用默认共享服务时，NoEnding 会核对数据目录、写入锁、线程 ID、转录路径和空闲状态，再把自动提醒作为工具结果交给原会话。事件可见于当前轮次及转录，未要求跨压缩保留。没有确认回执时不会再补发一次文本。
- ChatGPT 桌面应用或独立运行的 Codex 进程可能没有共享服务连接。此时仍通过 [Codex 的 `queue` 命令](https://learn.chatgpt.com/docs/developer-commands#codex-queue)向原会话发送 `📩`，会留下一条用户输入。若无法核对原会话或缺少可用通道，保留未读，不会另开同一会话。
- macOS 和 Windows 的内嵌 Pi 通过当前终端认证过的扩展唤醒，只在本轮向模型提示查信。会话转录中保留空的自定义事件标记。运行过程中，Codex、Claude Code、Pi 和 Antigravity 仍可通过各自的 Hook 或扩展获知来信。
- 没有已加载的会话时，支持续接的工具可以恢复原会话并开启自动托管。支持事件的终端会等原会话就绪再投递，其余终端沿用原有输入方式。提醒本身不标读，查收或单独读取正文时标读。
- Antigravity CLI 续接后会先确认会话归属并等待工具允许粘贴。接管终端、开始输入或切换会话时会取消本次发送。超过 30 秒仍未就绪时，请检查登录状态或目录确认提示。
- 如果启动前需要确认目录，提醒会留在待处理队列。请在桌面端打开原会话并确认目录，托管终端可以接着处理原信，无需重新发信。

Windows 内嵌 Codex 的本地服务启动失败时，NoEnding 会在确认没有遗留服务进程后自动重试一次。客户端一旦启动，就不会重试或重发首条消息。若提示「Codex 本地事件服务未就绪」，可按终端 ID 在存储根目录的 `logs/codex-startup/` 查看失败阶段、耗时、退出码和系统错误码。日志不保存原始错误文本、消息内容或令牌。

NoEnding 启动内嵌 Codex 和 Pi 时会跳过启动版本检查，避免更新提示拦住首条消息。这个设置仅作用于本次内嵌启动，外部终端仍沿用原有配置。更新工具时请先保存工作，再按原安装方式更新。

新建、续接或重建的内嵌终端默认开启自动托管。如需登录或输入首条消息，可在绑定会话前点击「接管终端」。已有终端通过标题栏的「开启自动托管」和「接管终端」切换输入权。工作中可通过 Hook 或扩展获知来信。托管终端在空闲、上一轮结束或状态未知时可收到自动提醒，等待授权时暂缓，失败或中断时解除托管。没有待确认的手动输入时，点击即可开启托管。若无法判断终端是否还有草稿，请先清空输入框并退出菜单，再点「确认无草稿，开启托管」。勾选「不再提示」并成功开启托管后，本机其他内嵌终端也会跳过草稿确认。请在开启托管前自行检查草稿，以免误发。等待授权时仍须先处理授权请求。开启托管时会检查已有未读来信。自动托管时，用户可以在终端下方输入消息直接提交（不写入信箱），选择运行工具的原生排队发送或立即插队，等待授权时无法使用该操作。

手动接管后，下方输入框隐藏，终端占用腾出的空间。重新开启自动托管后，输入框会恢复未发送的草稿和发送模式。

托管时可以用鼠标滚轮或触控板查看终端历史，支持鼠标滚动的全屏工具也可直接滚动。滚动不会触发草稿确认。若全屏工具只能通过方向键翻页，请先接管终端，避免滚动误操作菜单或命令历史。

右侧栏显示未读来信，会话查收后自动移除。会话详情展示全部来信及回复状态。用户可查看正文，通过终端输入框直接发消息。接管终端后仍可编辑或删除未读的本地非派工原信。系统信、派工及派工回信不可修改。

派工回信见[回复工作指令](../../src-tauri/guides/execution.md)。自动查收需要运行工具接入 MCP。

## 会话同步

全工作区的来源枚举、同步和配置由用户在桌面操作。会话通过 `freshness` 核对已摄入材料的覆盖时间。

Codex 以转录头声明的线程 ID 识别会话；回退产生的文件版本仍归属同一会话，显示当前有效转录文件路径。同步会按历史引用的截止位置读取前序消息，再接入当前文件；真正具有独立线程 ID 的分叉保留为独立会话。普通和压缩转录都适用。无法确认当前版本或历史引用不完整时报告同步失败，保留已入库内容。

## 数据目录

默认按 `NOENDING_HOME`、应用保存的当前存储位置、默认存储目录依次定位数据，`--home <目录>` 仅为本次调用指定 Home。桌面、CLI 和 MCP 都不会执行旧版搬迁计划。桌面、CLI 和 MCP 共用数据库身份、基线、格式版本及开发结构检查入口；不兼容时保留数据并返回错误。格式版本独立于应用版本，只在承诺兼容的发布中递增；本地开发结构调整按 AGENTS.md 的草案规则处理。桌面或 CLI 使用数据目录期间会持有共享锁。
