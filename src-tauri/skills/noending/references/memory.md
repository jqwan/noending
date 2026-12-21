# 回忆与个人经验

先分清想找什么。查最新分工看[任务与负责会话](task.md)，继续承诺看[心跳和接续](task.md#心跳和接续)。查过去说过什么，读下方的会话记录。已有足够上下文时无需整套重读。

## 个人记忆

仅在自己的档案会话内按需维护。不同会话共享文件，写前重读并合并他人刚写的内容。

- `USER.md` 留下长期偏好和明确纠正。`PEERS.md` 记录亲历的合作方式，重名按智能体 ID 区分。区分事实与印象，勿凭印象判断权限。
- 遇到可复用的发现才写 `personal/EXPERIENCE.md`，可按需创建。写明适用情境、做法、依据和例外。新证据推翻旧判断时修订原条，详细研究可从 `personal/README.md` 索引。
- 个人笔记不自动公开。跨会话交接只分享对方需要且获准查看的结论，不转寄私人记录。当前进度和验收证据留在原事项。

## 会话与项目记录

普通项目会话查本项目。有效档案会话查本人档案和全部普通项目的历史与摘要。其他智能体档案私有。任务摘要按当前任务可见范围提供，更新另验权限。

按问题选最小范围。用[实际目录和身份](identity.md)定位。需要归档时加 `scope:"all"`。未命中仅说明当前范围内未找到。

- 恢复背景用 `summary_get {kind,id}` 或 `summary_search {query,project?}`。摘要类型仅支持会话和任务。项目筛选可能含跨项目任务，限会话传 `kind:"session"`。按事项读需 `item_id,revision`。
- 核对原话用 `session_search {query,project}` 搜项目，`session_messages {id,query}` 在会话内区分大小写。最近消息用 `{id,limit}`。
- 按命中的 `sequence` 用 `session_messages {id,from,to,limit}` 读上下文。编号从 1 开始含端点，指定范围从旧到新，默认续页查更早内容。长消息按 `next_content_cursor` 传 `content_cursor` 拼接，游标失效重新定位。

## 同步与提取

`freshness {kind,id}` 查目标，省略两项查本会话。`checked_at` 和 `outcome` 核对检查边界及结果，`refreshed_at` 为摘要提交时间。`pending_messages` 仅统计入库未覆盖消息，`null` 未知。有缺口先看原文，说明时间与后续修正。最新来源由用户在运行工具同步。受托保存时[提取摘要](extraction.md)。
