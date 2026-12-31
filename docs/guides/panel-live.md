# 在会话右侧使用 Excalidraw Live

## 首次接入

准备 Node.js 24 和已经构建好的 Excalidraw Live。确认应用目录内有 `dist/live.js` 和 `dist/mcp-app.html`。在会话工作台点「＋」→「添加应用」，打开方式选「MCP App」，点「填入 Excalidraw Live 配置」，再选择目录。也可按下表填写。

| 字段 | 值 |
| --- | --- |
| 名称 | Excalidraw Live |
| 打开方式 | MCP App |
| 应用目录 | 选择 Live 工程根目录，保留整个工程 |
| 启动命令 | `["node","dist/live.js","--stdio"]` |
| 界面资源 | `ui://excalidraw-live/board.html` |

若桌面端找不到合适的 Node，把数组第一项替换为 Node 可执行文件的绝对路径。Windows 使用 `node.exe`。只信任来源和参数已核实的程序，服务会以当前用户权限在本机运行。

## 引用选区

打开应用，首次确认信任后从「我的画布」选图或新建。已有面板重新挂载时优先打开上次的画布，目标不存在时返回画布库。选中图形或框选范围，点「带入对话」，在当前会话检查引用后发送。

切换画布只更新目标 ID。选区引用包含画布 ID 和引用 ID，不携带图像、完整图纸或连接密钥。智能体需另行接入同一画布库的 Live MCP，按引用调用 `get_selection`，同时传入 `board` 和 `ref`。画布修订变化或引用过期后需重新选取。默认库在用户目录的 `.excalidraw-live` 下。自定义时让桌面端和智能体使用同一 `EXCALIDRAW_LIVE_HOME`。

## 支持范围

每个面板独立启动一个 stdio 服务。面板仅加载注册的自包含 MCP App HTML，禁止外部脚本、字体和网络请求，缺少的字体由本机回退。只转发明确标记为仅供应用使用的工具。Live 仅允许界面调用 `board_sync`，由工作台负责初次打开画布。其他应用需能自行初始化，不支持任意模型工具、外部链接或向对话注入文本。

## 验证

在两个会话分别打开不同画布，分别引用选区，确认各自的目标与引用匹配。重新挂载面板，确认两个目标分别恢复。用下列命令验证通信边界和真实 Live 选区隔离。后端实测需将环境变量 `NOENDING_TEST_LIVE_DIR` 指向已构建的 Live 工程绝对路径，测试会创建临时画布库。

```sh
pnpm test src/features/workbench/McpPanel.test.tsx
cd src-tauri
cargo test --locked --lib panel_mcp -- --include-ignored
```
