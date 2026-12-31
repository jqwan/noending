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

## 打开和恢复画布

打开新注册的应用，从「我的画布」选图或新建。已有面板重新挂载时优先打开上次的画布，目标不存在时返回画布库。默认库在用户目录的 `.excalidraw-live` 下。使用自定义库时，让桌面端和智能体使用同一 `EXCALIDRAW_LIVE_HOME`。

选中图形或框选范围，点「带入对话」，再[检查引用并发送](workbench.md#把内容带入消息)。引用形如 `Excalidraw Live · get_selection(board="…", ref="…")`。智能体需接入同一画布库才能读取选区。引用过期时重新选择。

## 支持范围

每个面板独立启动一个 stdio 服务。面板仅加载注册的自包含 MCP App HTML，禁止外部脚本、字体和网络请求，缺少的字体由本机回退。只转发明确标记为仅供应用使用的工具。Live 仅允许界面调用 `board_sync`，由工作台负责初次打开画布。其他应用需能自行初始化。应用不能调用任意模型工具、打开外部链接或直接发送消息。

## 验证

在两个会话分别打开不同画布。重新挂载面板，确认各自恢复上次打开的画布。用下列命令验证通信边界和画布隔离。后端实测需将环境变量 `NOENDING_TEST_LIVE_DIR` 指向已构建的 Live 工程绝对路径，测试会创建临时画布库。

```sh
pnpm test src/features/workbench/McpPanel.test.tsx
cd src-tauri
cargo test --locked --lib panel_mcp -- --include-ignored
```
