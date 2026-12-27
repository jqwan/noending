<div align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/banner-dark.png">
    <source media="(prefers-color-scheme: light)" srcset="docs/assets/banner-light.png">
    <img src="docs/assets/banner-light.png" alt="NoEnding — 对话会结束，上下文不会。" width="100%">
  </picture>
</div>

面向 macOS 和 Windows 的**本地智能体工作空间**。把分散在不同运行工具中的会话、项目和任务放到一起，让你找回之前的讨论、继续未完成的工作，并在不同会话和运行工具之间延续上下文。

## 为什么需要它

每个运行工具都攒着自己的历史，各自的续接命令只回到本会话。上周定下的结论，换个运行工具就得重新讲一遍；换个项目，连找都找不到。

NoEnding 在本机索引各个运行工具的会话记录。你可以搜索原话、查看当时的讨论，也可以让当前会话回顾之前的决定，接着往下做。

## 能做什么

- **集中管理会话**。阅读和查找不同运行工具的本地历史，按运行工具支持的方式在内嵌终端、系统终端或桌面应用中继续工作。
- **围绕项目和任务协作**。组织 Git 仓库、worktree 和普通目录。一个任务可关联多个项目，按事项查看进展、阻碍和验收结果。
- **查看项目文件和 Git 变更**。桌面文件面板可按已登记目录浏览、预览文件，在本地仓库查看差异、暂存、提交和管理分支。可启用[任务分支与工作树](docs/guides/tasks.md#任务分支与工作树)，按需隔离并行事项。
- **资料库**集中管理想法、指令模板和运行指南模板。打开想法可阅读 Markdown 正文，跳转到关联项目或来源会话，也可以在详情页编辑或删除。
- **按需回顾**。使用 `ne-recall` 从已同步的会话原文中找回决定、理由和待办。
- **统一管理技能**：发现本地 Skill，选择迁移到 NoEnding 技能库或引用原目录，设置用户级和项目级启用范围。
- **[任务协作指南](src-tauri/guides/tasks.md)** 介绍如何分工和验收。每个任务至少关联一个本地项目，可以同时关联普通项目和智能体项目。所有有效会话都能查看本工作区的任务，负责人安排调度和验收，执行会话按轮次报告进度、求助和送验。
- **[运行指南](docs/guides/agents.md#运行指南)** 在运行工具、普通项目和智能体详情中预览指南，用模板替换全文或追加内容。
- **长期智能体**可以从同一档案目录启动多个会话，每个会话分别负责自己的任务。
- **在会话中使用上下文**。通过 MCP 核验身份后，会话可查阅本人和所属项目的历史。每个会话都有独立的私人信箱。本机来信可[关联任务和事项](docs/guides/tasks.md#信件关联)，点击即可查看。

会话历史和工作数据保存在本机。

![会话看板：浏览不同运行工具的会话及其项目和工作目录](docs/assets/app-sessions.png)

## 快速开始

工程基于 Tauri 2、React、TypeScript、Rust 和 SQLite。准备 Node.js 22、pnpm 10、Rust stable，以及对应平台的 Tauri 2 构建工具。

```bash
git clone https://github.com/jqwan/noending.git
cd noending
pnpm install --frozen-lockfile
pnpm tauri dev
```

`pnpm tauri dev` 同时启动前端开发服务和桌面应用，无需另行配置数据库服务。开发和测试时请先将 `NOENDING_HOME` 指向独立的绝对路径，例如仓库下的 `.tmp/dev-home`。需要新建或继续 CLI 会话时，安装对应运行工具 CLI，并完成其自身的模型配置与登录。

默认开发入口保留 Vite 热更新。修改 Rust 后先编译，成功后由新构建向同一工作区的后台申请交接。编译失败时原进程继续运行，终端启动和消息写入完成后即可切换。工作中的会话会中断，切换后自动接续。通过 `ne service restart` 重启后台不会关闭 Vite。主动停止后台或打开其他构建后，要重新接入开发版，请结束当前开发命令并重新运行 `pnpm tauri dev`。

`Ctrl+C` 结束前端服务和源码监听，桌面后台仍可从菜单栏或托盘完全退出。给 `pnpm tauri dev` 加参数会直接使用 Tauri CLI，此时沿用它的重编译和退出行为。

[跨平台开发与候选包](docs/development/testing.md#跨平台开发与候选包)介绍本地验证、主干自动回归和按需构建。任务分支可手动验证 macOS 和 Windows，无需个人设备在线。

本地生成安装包可运行以下命令。

```bash
pnpm tauri build
```

在 Mac 本机验证没有开发者证书的构建时，先给命令行工具和应用签名，再检查两者均有 Hardened Runtime 标记。桌面会话连接器要求运行时保护。以下命令只适用于本机构建的未签名应用，分发包请使用正式签名流程。

```sh
app=src-tauri/target/release/bundle/macos/NoEnding.app
codesign --force --sign - --options runtime --timestamp=none "$app/Contents/MacOS/ne"
codesign --force --sign - --options runtime --timestamp=none "$app"
codesign --verify --deep --strict "$app"
for target in "$app" "$app/Contents/MacOS/ne"; do
  codesign -dv --verbose=3 "$target" 2>&1 | grep 'flags=.*runtime'
done
```

需要转换已有开发库时，由本机已核验会话通过 MCP 发起[受保护升级](docs/guides/background.md#由本机已核验会话发起升级)。[开发构建间的转换](docs/development/storage.md#开发构建间的转换)说明如何生成和验证本次转换方案。

首次安装或数据库结构一致时，先完全退出 NoEnding，再运行 `python3 scripts/install-macos.py`。它将已签名的应用安装到 `~/Applications/NoEnding.app`，在 `.tmp/` 保留旧包，并由新主程序刷新当前工作区已登记的同路径正式版。使用自定义工作区时请保持 `NOENDING_HOME` 一致。首次安装需打开一次应用。安装中断后，请打开安装位置的应用以刷新后台登记。可用 `python3 scripts/test_install_macos.py` 在临时目录验证已签名的构建，包括回执丢失、并发安装和回滚。

构建产物位于 `src-tauri/target/release/bundle/`。前端单独构建使用 `pnpm build`；桌面窗口与打包配置见 [tauri.conf.json](src-tauri/tauri.conf.json)，开发约定见 [AGENTS.md](AGENTS.md)。

## 支持的运行工具

| 运行工具 | 新建会话 | 继续会话 |
| --- | --- | --- |
| Codex | ✓ `codex` CLI | CLI 或 Codex 桌面端 |
| Claude Code | ✓ `claude` CLI | CLI |
| Pi | ✓ `pi` CLI | CLI |
| Antigravity | ✓ `agy` CLI | CLI 会话用 CLI；IDE 会话打开应用 |
| Qoder | — | 打开 Qoder 应用 |
| WorkBuddy | — | macOS 定位到会话，Windows 打开 WorkBuddy |
| DSH | — | 打开 DeepSeek Harness 应用 |
| ZCode | — | 打开 ZCode 应用 |

以上运行工具均支持历史摄入。「打开应用」表示打开对应桌面应用，不自动定位会话。新建需要安装对应 CLI，桌面端继续需要安装对应应用。

## 用起来

1. **接入历史**：在「运行工具」查看安装情况、检测 CLI，并管理会话来源目录。
2. **开启工作**：在「新会话」选择项目、工作目录和运行工具，并按运行工具能力选择模型与思考等级。输入首条消息后发送，也可留空直接打开终端。
3. **找回上下文**：在会话标题栏打开「聊天」或「历史消息」，也可以通过顶部「查找」定位之前的对话。
4. **管理技能**：在「技能」看板托管本地 Skill，并配置启用范围；项目详情也可管理项目技能。
5. 在「智能体」看板按需创建智能体。运行指南可以留空，在详情页可以应用指南模板或新建会话。
6. 在「任务」中查看目标、负责会话和临时进度。打开事项可查看各轮工作信、求助、送验和验收结果，自办完成的事项标为「负责人自办」。
7. 按需归档已结束的任务。归档后保留事项、调度和关键活动。

<details>
<summary>细节与边界</summary>

- **接入历史**：默认来源和手动添加的来源都会参与自动同步，也可按全部来源、运行工具或单个来源手动同步。
- 可在内嵌终端继续的会话支持「聊天」。Enter 发送，Shift+Enter 换行。终端未运行时，发送会自动接续原会话。已归档或无法接续且没有活动终端的会话只显示「历史消息」。需要确认操作、处理中断或原生工具提示时，可切回终端。
- 当前会话的新回复会在同步后快速逐字显示，点击可立即读完。向上翻阅时保持阅读位置，跳回最新可恢复跟随。工作状态取自运行工具，消息展示结束不代表本轮已完成。开启系统的减少动态效果时直接显示全文。
- 在聊天或历史消息页按 ⌘F / Ctrl+F 搜索当前会话。悬停右侧刻度预览提问，点刻度跳转，点上方的列表图标打开提问目录。本机会话在本次使用期间记住翻阅位置，搜索命中优先定位。
- 点击消息下方的图标复制原文、查看全文，或把回复引用到聊天草稿。也可选中一段文字后点「引用」，或重新编辑之前发过的消息。代码块支持单独复制和换行。本机聊天可以点回形针插入文件路径。这些操作保留原草稿，确认发送后才提交。
- 关联本机项目的聊天中，点行内代码或 Markdown 链接中的项目文件位置（如 `src/main.tsx:12`），可以在右侧文件栏查看对应行。只有点击时才按当前项目的目录范围查找。
- **开启工作**：长内容可在终端中输入。文件访问受操作系统和运行工具的权限约束。
- 用 `ne-recall` 回顾时可指定问题和会话范围。会话只能查阅有权限的历史。
- **管理技能**：引用的源目录若本身就在运行工具生效路径，该物理入口会保持启用，其他链接入口可正常启停。
- 智能体档案只管理运行指南 `AGENTS.md`，NoEnding 另外准备运行工具入口和技能。智能体姓名、ID 和联系方式由工作区提供。归档保留资料和会话，永久删除智能体项目时也会删除档案目录。详见[智能体档案与会话权限](docs/guides/agents.md)。
- 归档会保留记录。永久删除会话会清理其本地历史，运行工具保留的源文件可能在后续同步时再次被发现。删除智能体项目还会删除档案目录，请先核对影响范围。

</details>

### 查找

使用顶部「查找」（macOS `⌘K`、Windows `Ctrl+K`），按名称查找项目、任务、会话、运行工具或技能；项目和会话也可按目录匹配。切换到「历史消息」可搜索本机和支持搜索的互联工作区。参见[工作区互联](docs/guides/workspace-links.md)。

### 历史同步

桌面应用启动时会同步历史消息，回到前台后按检查间隔补充同步。普通查询不会自动扫描来源或调用模型。

### 设置

「设置」支持浅色、深色或跟随系统。在「数据存储目录」中可查看、复制或打开当前的工作区和数据库路径。新工作区默认位于用户主目录的 `~/.noending/`（Windows 为 `%USERPROFILE%\.noending\`），位置固定。

[工作区存储](docs/development/storage.md)使用 SQLite。原生会话记录仍由运行工具管理。默认通过接口访问。直接读写的授权范围见[工作区数据与凭据](docs/guides/agents.md#工作区数据与凭据)。

## CLI、MCP 与内置技能

在「运行工具」或「插件包」中打开 [NoEnding 官方插件](docs/guides/packages.md#noending-官方插件)，可以查看包内技能和 MCP 配置，按运行工具启停插件。工作区会保留启停选择，内置组件随应用自动更新。

通过 MCP 调用 `session_identity` 核对当前身份。`task_list` 默认查当前项目，无项目时查整个工作区。传 `scope:"all"` 可查全部项目，传 `project_id` 可指定项目。新建和续接会话限本项目或本会话负责的进行中任务关联项目，详见[会话控制与信箱](docs/guides/mcp.md#会话控制与信箱)。

`ne` 与 `noending` 使用同一套命令。NoEnding 会核验当前会话身份，无项目会话也可以发起协作。内嵌终端的启动与查信提醒由桌面端负责。支持的应用默认开启[桌面会话授权](docs/guides/mcp.md#桌面会话授权)，可在运行工具详情页查看接入状态。macOS 和 Windows 的[系统终端会话](docs/guides/mcp.md#macos-和-windows-系统终端中的会话)也可通过受管 MCP 核验身份。

用 `workspace_tools {"guide":"index"}` 或 `ne guide` 查看指南目录，可按需[排查后台状态](src-tauri/guides/service.md#后台管理)，或核对[会话权限](src-tauri/guides/identity.md#会话权限)。

手动快捷指令包括记录想法 `ne-idea`、任务协作 `ne-task` 和历史回顾 `ne-recall`。包内技能随 [NoEnding 官方插件](docs/guides/packages.md#noending-官方插件) 按运行工具统一启停，在插件详情中查看。

## 文档

- [CLI 使用说明](docs/guides/cli.md)：安装、后台管理、运行工具检查和身份诊断。
- [MCP 接入说明](docs/guides/mcp.md)：服务配置和工具用法。
- [智能体档案与会话权限](docs/guides/agents.md)介绍智能体分身、联系人和会话权限。
- [任务、调度和验收](docs/guides/tasks.md)介绍自办、并行执行、追加工作信、原信反馈与验收。
- [工作区指南](src-tauri/guides/index.md)和[任务协作指南](src-tauri/guides/tasks.md)提供分步操作指南。
