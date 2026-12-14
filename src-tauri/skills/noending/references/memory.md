# 找回记忆

回顾决定时找最近确认的结论，必要时核对原话和后来修正。交接时找进展、证据和下一步。回答注明依据和覆盖缺口。

## 选择范围

按问题选择当前会话、指定项目或任务，证据不足时在可见对象内扩大范围。查任务可用协作摘要与关联项目的会话历史，跨项目的结论需核对实际归属。查询历史可用 `scope=all` 包含归档记录。所有结果只覆盖当前 Home 中本会话有权读取的材料。普通项目会话可查本项目会话原文和摘要。有效的智能体档案会话可查本人档案项目与全部普通项目的会话原文、会话摘要和项目摘要，无需入队或任职。其他智能体的档案仍然私有。所有已核验的有效会话均可查看和搜索任务摘要，包括已归档任务。协作室记录、提取与更新权限单独核验。

摘要适合恢复背景和进展。核对原话时可以直接搜消息，再读命中消息的完整正文和必要上下文。查询使用受信的 CLI/MCP 入口，查其他会话所需依据通过有权取得的入库记录或向对方发信取得。单次未命中只能说明在所查范围内没有匹配结果。

## 判断记忆是否足够新

需要确认现状时，查看目标 `freshness`。`checked_at` 表示上次成功检查的时间边界，结合 `outcome` 判断最近一次检查是否成功。`refreshed_at` 表示摘要成功提交的时间。`pending_messages` 只统计已入库且尚未纳入摘要的消息。`null` 表示未知，范围变化、历史改写或子摘要变化也可能产生待更新状态。

摘要尚未覆盖相关消息时，可直接查历史回答。需要最新来源内容时，请用户在桌面同步，再查已入库结果。要保存或更新摘要时，走[摘要提取](extraction.md)。执行进展记在[任务事项](task.md#任务事项)。

# 查询操作

## 定位与范围查询

| 目的 | CLI | MCP |
| --- | --- | --- |
| 确认 Home 与能力 | `ne status` | `status` |
| 定位项目 | `ne project resolve --path PATH` | `project_resolve`，`path` 为实际项目绝对目录 |
| 原生身份转 NoEnding 身份 | `ne session resolve --tool TOOL --native-id NATIVE_ID` | `session_resolve {tool, native_id}`，使用调用方已知的原生主会话 ID |
| 查询单个对象 | `ne session/task/project show ID`，三者选一 | `object_get`，`kind` 和 `id` |
| 项目会话 | `ne session list --project ID --scope all` | `object_list`，`kind=session`、`project`、`scope=all` |
| 项目关联任务 | `ne task list --project ID --scope all` | `object_list`，`kind=task`、`project`、`scope=all` |
| 目标更新状态 | `ne freshness --session ID`，或 `--task ID` / `--project ID` | `freshness`，同时提供 `kind` 和 `id` |
| 本会话更新状态 | `ne freshness` | `freshness`，不提供 `kind` 和 `id` |

项目和会话的定位规则见[身份发现](identity.md)。按 `next_cursor` 继续查询时保留原范围。

## 摘要与证据

| 目的 | CLI | MCP |
| --- | --- | --- |
| 完整摘要与覆盖状态 | `ne session/task/project summary ID`，三者选一 | `summary_get`，`kind` 和 `id` |
| 摘要事项搜索 | `ne summary search --query TEXT --project ID --scope all`；当前身份可见范围省略 `--project` | `summary_search`，`query`、可选 `project`、`scope=all` |
| 按事项读取 | `ne session/task/project summary ID --item-id ITEM_ID --revision REVISION` | `summary_get`，同时提供 `item_id` 和 `revision` |
| 项目会话历史搜索 | `ne search --query TEXT --project ID --scope all` | `session_search`，`query`、`project`、`scope=all` |
| 当前已确认会话内搜索 | `ne session search ID --query TEXT` | `session_messages`，`id` 和 `query` |
| 看最近的历史消息 | `ne session messages ID --limit 8` | `session_messages`，`id` 和 `limit` |
| 阅读完整消息及上下文 | `ne session messages ID --from ORDINAL --to ORDINAL --limit 8` | `session_messages`，`id`、`from`、`to`、`limit` |
| 继续读超长消息正文 | `ne session messages ID --content-cursor CURSOR` | `session_messages`，`id` 和 `content_cursor` |

`ne search` / `session_search` 优先全文检索，无命中时回退字面子串；会话内搜索用大小写敏感的子串匹配，摘要搜索忽略 ASCII 大小写。项目筛选也可能命中跨项目任务摘要，只查项目会话摘要时可指定 `kind=session`。

通过命中的会话 ID 与 `sequence` 读取完整消息。`from` / `to` 采用从 1 开始的消息编号，包含端点。默认读取最近的消息，续页查更早内容；指定编号范围时按从旧到新续页。长消息按 `next_content_cursor` 读取并拼接 `content`。遇到 `stale_cursor` / `stale_result` 时，重新定位后查询。

## 同步与提取

来源与同步由用户在运行工具页面管理。根据目标的检查时间说明材料缺口；用户同步后再查目标。保存摘要按[整理摘要](extraction.md)提交。
