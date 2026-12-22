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

NoEnding 把这条链路收敛到一处：

![上下文流转：各家运行工具的历史经摄入进入本地库，按需提取成摘要与事项，再通过会话界面、CLI 或 MCP 查阅](docs/assets/context-flow.png)

会话会结束，上下文不会。

## 能做什么

- **集中管理会话**：阅读和查找不同运行工具的本地历史，在内嵌终端或对应桌面应用中继续工作。
- **围绕项目和任务协作**：组织 Git 仓库、worktree 和普通目录；一个任务可关联多个项目，独立任务事项记录进展、验证结果和待解决的问题。
- **积累工作上下文**：按需整理会话摘要，保留结论、细节与后续；支持展开细则和复制。
- **统一管理技能**：发现本地 Skill，选择迁移到 NoEnding 技能库或引用原目录，设置用户级和项目级启用范围。
- **[任务协作技能](src-tauri/skills/ne-task/SKILL.md)** 让已核验的会话直接组织分工。普通项目、无项目和智能体会话都能发起。负责会话可在关联普通项目里自动派工，或指定具备执行能力的其他会话，随后跟进回信并验收。
- **长期智能体**可以从同一档案目录启动多个会话，每个会话分别负责自己的任务。
- **在会话中使用上下文**：在内嵌终端或已授权的桌面会话中使用 CLI 或 MCP。NoEnding 核验当前会话后，按当前项目、智能体身份和任务责任开放历史、摘要和工作工具。

会话历史和工作数据保存在本机；AI 摘要可通过你自己的运行工具 CLI 提取，也可由已启用提取技能的当前会话完成。

![会话看板：浏览不同运行工具的会话及其项目和工作目录](docs/assets/app-sessions.png)

## 快速开始

工程基于 Tauri 2、React、TypeScript、Rust 和 SQLite。准备 Node.js 20、pnpm 9、Rust stable，以及对应平台的 Tauri 2 构建工具。

```bash
git clone https://github.com/jqwan/noending.git
cd noending
pnpm install --frozen-lockfile
pnpm tauri dev
```

`pnpm tauri dev` 同时启动前端开发服务和桌面应用，无需另行配置数据库服务。开发和测试时请先将 `NOENDING_HOME` 指向独立的绝对路径，例如仓库下的 `.tmp/dev-home`。需要新建会话、继续 CLI 会话或提取摘要时，安装对应运行工具 CLI，并完成其自身的模型配置与登录。

默认开发入口保留 Vite 热更新。修改 Rust 后先编译，成功后由新构建向同一工作区的后台申请交接。编译失败时原进程继续运行，等内嵌会话处理结束、终端启动和消息写入完成后，会关闭内嵌终端并切换。通过 `ne service restart` 重启后台不会关闭 Vite。主动停止后台或打开其他构建后，要重新接入开发版，请结束当前开发命令并重新运行 `pnpm tauri dev`。

`Ctrl+C` 结束前端服务和源码监听，桌面后台仍可从菜单栏或托盘完全退出。给 `pnpm tauri dev` 加参数会直接使用 Tauri CLI，此时沿用它的重编译和退出行为。

生成安装包：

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

本机安装或升级时，先完全退出 NoEnding，再运行 `python3 scripts/install-macos.py`。它将已签名的应用安装到 `~/Applications/NoEnding.app`，在 `.tmp/` 保留旧包，并由新主程序刷新当前工作区已登记的同路径正式版。使用自定义工作区时请保持 `NOENDING_HOME` 一致。首次安装需打开一次应用。安装中断后，请打开安装位置的应用以刷新后台登记。可用 `python3 scripts/test_install_macos.py` 在临时目录验证已签名的构建，包括回执丢失、并发安装和回滚。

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
3. **找回上下文**：在会话详情中阅读摘要，按需「更新摘要」或「重新生成」。
4. **管理技能**：在「技能」看板托管本地 Skill，并配置启用范围；项目详情也可管理项目技能。
5. 新工作区打开「智能体」即可找到 Mora。可在详情页查看智能体 ID、编辑运行指南或新建会话，也可另建自己的智能体。
6. 在「任务」中查看目标、负责会话、进展和阻碍。打开事项可核实每次调度、反馈和验收依据。
7. 按需归档已结束的任务。归档后保留事项、调度和关键活动。

<details>
<summary>细节与边界</summary>

- **接入历史**：默认来源和手动添加的来源都会参与自动同步，也可按全部来源、运行工具或单个来源手动同步。
- **开启工作**：长内容可在终端中输入。内嵌终端保护工作区数据库和其他智能体的档案。
- 在会话中用 `$ne-extract` 增量提取摘要，也可指定有权限的会话 ID。在会话详情的摘要卡片点「更新摘要」或「重新生成」，可以发信委托会话处理。
- **管理技能**：引用的源目录若本身就在运行工具生效路径，该物理入口会保持启用，其他链接入口可正常启停。
- 智能体档案只管理运行指南 `AGENTS.md`，NoEnding 另外准备运行工具入口和技能。智能体姓名、ID 和联系方式由工作区提供。归档保留资料和会话，永久删除智能体项目时也会删除档案目录。详见[智能体档案与会话权限](docs/guides/agents.md)。
- **整理工作空间**：删除只清理 NoEnding 本地数据，保留运行工具源文件；后续同步可能重新摄入这些会话。

</details>

### 查找

使用顶部「查找」（macOS `⌘K`、Windows `Ctrl+K`），按名称查找项目、任务、会话、运行工具或技能；项目和会话也可按目录匹配。切换到「历史消息」可搜索本机和支持搜索的互联工作区。参见[工作区互联](docs/guides/workspace-links.md)。

### 同步与摘要

历史同步与摘要更新分开进行：同步负责获取会话消息，摘要按需整理。桌面应用启动时会同步，回到前台后按检查间隔补充同步；普通查询不会自动扫描来源或调用模型。

通过会话标题栏的「历史消息」查看完整对话。

### 设置

「设置」支持浅色、深色或跟随系统，也可更改数据存储位置，重启后生效。默认目录为 macOS 的 `~/.noending/`、Windows 的 `%USERPROFILE%\.noending\`。

存储目录按需登记为普通项目。智能体档案及其子目录归属对应智能体。从存储目录启动会话不会获得额外权限。参见[终端文件隔离](docs/guides/agents.md#终端文件权限)。

## CLI、MCP 与内置技能

在「运行工具」或「插件包」中打开 [NoEnding 官方插件](docs/guides/packages.md#noending-官方插件)，可以按工具检查和修复 Skill、MCP、Hook 和 CLI 接入，启停选择随工作区保留。

通过 CLI 或 MCP，已核验的普通项目会话可以查阅本项目关联的任务，按指令执行并回复原信。负责会话管理任务、调度和验收。`ne` 与 `noending` 使用同一套命令。NoEnding 会核验当前会话身份，无项目会话也可以发起协作。内嵌终端的启动与查信提醒由桌面端负责。支持的应用默认开启[桌面会话授权](docs/guides/mcp.md#桌面会话授权)，可在运行工具详情页查看接入状态。macOS 和 Windows 的[系统终端会话](docs/guides/mcp.md#macos-和-windows-系统终端中的会话)也可通过受管 MCP 核验身份。

内置的 `noending` 技能提供产品帮助和会话核验指引。可用它[排查后台状态](src-tauri/skills/noending/references/service.md#后台管理)，或核对[会话权限](src-tauri/skills/noending/references/identity.md#会话权限)。

`ne-task` 技能负责规划、派工、回信、交接和验收。包内技能随 [NoEnding 官方插件](docs/guides/packages.md#noending-官方插件) 按运行工具统一启停，在插件详情中查看。

## 文档

- [CLI 使用说明](docs/guides/cli.md)：命令安装、查询、同步、摘要提取与更新状态。
- [MCP 接入说明](docs/guides/mcp.md)：服务配置和工具用法。
- [智能体档案与会话权限](docs/guides/agents.md)介绍智能体分身和终端文件权限。
- [任务、调度和验收](docs/guides/tasks.md)介绍自办、并行执行、原信反馈与验收。
- [工作区技能](src-tauri/skills/noending/SKILL.md)和[任务协作技能](src-tauri/skills/ne-task/SKILL.md)提供分步操作指南。
