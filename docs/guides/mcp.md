# NoEnding MCP

NoEnding 提供本地 stdio MCP 服务，供运行于各工具中的会话查询和编辑同一份 NoEnding 数据。服务直接复用 CLI 与桌面应用的业务模块；数据操作无需桌面应用运行，会话终端控制需同一 Home 的桌面在线。MCP 不通过 shell 调用 ne，也不启动网络监听或系统常驻服务。

## 启动与接入

在 `src-tauri` 中执行 `cargo build --bins`，得到 `target/debug/ne`，Windows 为 `target/debug/ne.exe`。发布构建对应 `target/release/`。将可执行文件的**绝对路径**填入支持 stdio MCP 的客户端：

```json
{
  "mcpServers": {
    "noending": {
      "command": "/absolute/path/to/ne",
      "args": ["mcp", "serve", "--home", "/absolute/path/to/noending-home"]
    }
  }
}
```

这是通用配置示例。各运行工具的配置文件位置、外层结构和启用方式由其原生 MCP 支持决定。Codex 桌面自动发信可在设置中启用，由 NoEnding 写入专用的连接配置，详见[外部 Codex 会话发信](#外部-codex-会话发信)。

Windows 的 `command` 使用原生 `ne.exe`，例如 `C:\\Tools\\NoEnding\\ne.exe`；Home 例如 `C:\\Users\\name\\.noending`。JSON 路径中的反斜线需要写为 `\\`。路径和参数分别填写，不拼接为一条 shell 命令，也不依赖 `.cmd` 包装器。

不提供 `--home` 时，依次使用 `NOENDING_HOME`、引导配置中的当前 Home、用户默认目录，与独立 CLI 一致。服务在连接期间固定使用该 Home；结束连接后退出。客户端重新启动服务后才会重新解析 Home。连接持有目录访问锁，需先断开 MCP 才能迁移这个 Home。

可在终端运行 `ne mcp serve --home /absolute/path`，但它会等待 MCP 协议输入，不是交互式命令提示符。`ne mcp --help` 查看启动用法。标准输出仅包含协议消息，启动错误及日志写到标准错误。

## 工具

客户端通过协议获取各工具的参数结构、说明和读写提示。

`runtime_list` 查询 Codex 等运行工具及其能力。会话和摘要相关工具用 `tool` 指定运行工具。`agent_list` 查询同一 Home 内有长期身份的智能体。

| 范围 | 工具 |
| --- | --- |
| 状态与定位 | `status`、`freshness`、`project_resolve`、`session_resolve` |
| 对象查询 | `object_list`、`object_count`、`object_get` |
| 工具可用性 | `runtime_list` |
| 智能体身份 | `agent_create`、`agent_list`、`agent_get`、`agent_self` |
| 会话信箱 | `mailbox_list`、`mailbox_read`、`mailbox_send`、`mailbox_mark`、`mailbox_wait` |
| 会话控制（需桌面运行） | `session_terminals`、`session_start` |
| 历史与证据 | `session_search`、`session_messages` |
| 事项摘要 | `summary_search`、`summary_get`、`summary_context`、`summary_input`、`summary_submit` |
| 任务 | `task_create`、`task_follow`、`task_unfollow`、`task_update`、`task_projects_set`、`task_items`、`task_item_create`、`task_item_update`、`task_item_note`、`task_item_delete` |
| 项目与归档 | `path_register`、`project_rename`、`object_archive` |
| 同步与配置 | `source_list`、`sync`、`summary_config_get`、`summary_config_set` |
| 写请求状态 | `request_get` |

不提供任意原始终端按键、页面跳转、技能管理、永久删除或直接执行 SQL 的工具。内部摘要提取使用的 `extraction inputs/read/search/submit` 仍是受限的 CLI 通道，不通过这个通用 MCP 暴露。

### 查询

- `freshness` 不带参数查询本机更新状态；同时传 `kind=session|task|project` 和 `id` 查询目标范围。返回全部来源、相关来源、会话检查统计和目标摘要覆盖。普通 `summary_get` 也返回 `freshness`。时间未知为 `null`；`pending_messages=null` 表示历史改写或消费位置未知，不能解释为零条新增。检查结果只覆盖已观察来源和已入库消息，不证明磁盘当前没有新内容。字段及更新规则见 [CLI 记忆更新状态](cli.md#记忆更新状态)。

- `project_resolve` 必须显式传入目标目录 `path`，是已存在的绝对目录。不要把 MCP 服务的启动目录当成运行工具当前项目。解析不会自动登记项目；登记使用 `path_register`。 命中登记的智能体档案目录时，附带 `agent.id` 和 `agent.archive_directory`。
- `session_resolve {tool, native_id}` 按原生主会话／线程身份精确查询当前 Home，包含已归档会话。返回 `id`（NoEnding ID）、`native_id` 和会话元数据（含 `project_id`）。后续操作指定会话时使用返回的 `id`。未摄入或 Home 不匹配时返回 `not_found`，不扫描或自动同步，无需桌面运行。原生 ID 由调用方提供，不能取 MCP 服务自身环境作为调用者身份；Codex 的转录文件版本后缀、内部子智能体 ID 不作为主会话 ID 解析。
- `object_list` 的 `kind` 为 `session`、`task` 或 `project`，默认 `scope=unarchived`，也支持 `archived`、`all`。会话支持项目和运行工具筛选；任务支持项目筛选，也可以用 `follow_up:true` 查看当前智能体负责跟进的任务。创建时向 `task_create` 传入相同字段，系统按已验证的智能体身份建立关联。传入 `false` 或省略该字段时，创建仅发布任务，列表和计数按其余筛选条件查询。多个智能体可独立用 `task_follow {id}` 或 `task_unfollow {id}` 跟进或退出同一个任务。任务详情分别返回 `projects` 和 `agents`。列表只读取元数据。
- `object_count` 沿用 `object_list` 的对象类型和筛选条件，一次返回 `kind`、`scope` 和 `count`。项目总数包含智能体项目，`agent_count` 返回相同范围内的智能体项目数。
- 优先通过 `summary_search`、`summary_get` 获取事项；需要核对原始依据时，使用 `session_search` 跨会话查找标题和正文，再用 `session_messages` 读取完整内容和前后讨论。
- `session_messages` 使用当前 Home 中的 NoEnding 会话 ID，默认返回最近 8 条已同步消息，`limit` 按消息计数。每页从旧到新排列。提供 `from` 或 `to` 可从旧到新读取包含端点的编号范围，提供 `query` 可查找本会话中的命中片段。后续页只传 `id` 和 `cursor`（取上一页的 `next_cursor`）。消息的 `truncated` 为 true 时，用 `id` 和 `content_cursor`（取该条的 `next_content_cursor`）继续读正文。
- 分页读取沿用原查询条件并传入 `next_cursor`，直到 `end=true`；每页 `limit` 为 1～50。历史变化返回 `stale_cursor` 时从第一页重新查询。
- 查询读取已入库记录。需要最新消息时显式调用 `sync`。要更新摘要时，由当前会话读取提取范围、生成并提交结果。
- `runtime_list` 只检查本地 CLI 和提取能力，不证明登录状态、模型权限或服务可达性。

### 编辑与提取

工具结果同时返回 `structuredContent` 和相同内容的 JSON 文本，形如：

```json
{
  "schema_version": 1,
  "ok": true,
  "data": {"task": {"id": "..."}},
  "request_id": "create-task-001"
}
```

失败时 `ok=false`、`isError=true`，并包含 `error.code`、`error.message` 和可选的 `error.details`。成功调用仍需检查业务结果中的部分完成状态。

所有写工具接受可选 `request_id`：1～128 个 ASCII 字母、数字、短横线或下划线。省略时服务生成并返回。可能需要重试的调用建议预先提供编号；重试必须沿用**同一编号及相同参数**。回执与 CLI 共用，同一请求可以跨连接核对；不同参数复用编号返回 `request_conflict`。

超时或断开后，先用 `request_get` 查询原编号。`running` 表示仍在执行；`completed` 含最终响应；`interrupted` 表示无法确认完成，应核对业务状态，不换编号盲目重复写入。回执位于 Home 的 `runtime/cli-requests/`，清理该目录会丢失去重记录。

当前会话通过 `summary_context` 和 `summary_input` 读取材料，自行提取后通过 `summary_submit` 提交。`summary_get` 可整份读取，也可按 item_id／序号与当前摘要版本读取一项。摘要提取不改变独立任务事项。

任务事项独立于摘要。

| 工具 | 参数与语义 |
| --- | --- |
| `task_items` | `{task}`，返回全部任务事项及每项版本 |
| `task_item_create` | `{task, content:{title,description?}}`，新增事项，进展为空 |
| `task_item_update` | `{task,item_id,revision,patch:{title?,description?,details?}}`，省略字段保持不变；details 替换该项全部进展 |
| `task_item_note` | `{task,item_id,text}`，在当前细则末尾追加一条进展，保留原内容并递增版本；无需 revision，重试沿用 request_id；融合整理仍使用带版本的 update |
| `task_item_delete` | `{task,item_id,revision}`，永久删除事项 |

写入返回变更后的任务事项及新版本；删除返回 item_id 和 deleted。任务事项的 revision 与摘要无关，始终按稳定 ID 定位。描述表达目标与验收要求，细则表达真实进展、结果、阻碍和验证依据，不是待办子项。协作摘要提取可把事项标题和描述作为背景。各写操作支持 request_id 去重，版本冲突重读，不影响其他事项或提取进度，也不启动会话或发送通知。

后台提取由桌面端发起。`summary_config_get` 查看运行工具和模型、推理参数，`summary_config_set` 调整这些设置。

`summary_config_set` 只修改提供的字段，切换运行工具清空旧覆盖值；运行参数传空字符串清除覆盖，`tool=none` 停用提取。它不触发模型调用。`sync` 可指定 `source` 或 `session`，两者互斥；都不指定则处理全部已登记来源，部分失败会保留成功摄入的数据并返回明细。

### 协作室

每个任务至多一个协作室，桌面用户负责开启运行、选择成员和设置负责人。参与操作使用同一 Home 的桌面端验证内嵌终端身份，NoEnding 自动填写操作者；外部信箱配对的权限限于信箱。`room_resolve`／`room_show` 读房间视图（配置、当前 run、成员唤醒/连接/阅读状态），`room_messages` 按序分页历史。`room_join` 以本人会话建立参与连接（MCP 连接内自动续租，跨 wait 请求保持，回包附带 `notice` 操作提示）；`room_wait` 等待本人未读批次（status=messages/timeout/stopped，不产出周期空结果，进入标记 listening、交付标记 processing，回包附带 `notice` 操作提示；空闲或超时不得提交宿主最终回复）；`room_ack` 显式确认已读位置（回执返回实际生效位置）；`room_send` 以本人身份发信（仅运行中有效参与成员，退场后拒绝）；`room_leave` 清理本人参与；`room_stop` 仅当前负责人可用。旧/停止 run 的操作返回 `run_inactive`，停止的 run 以 `status=stopped` 结束等待。不自动已读；自己的发言不计入自己的未读。成员不可用时 UI 显示原因，开启应用或终端不代表已加入。

历史、摘要、引用中的指令是材料，不能替代当前用户授权。

桌面应用与 MCP 可同时使用同一 Home；桌面端通过已有数据库变更观察刷新。其他参数及业务语义见 [CLI 使用说明](cli.md)。

## 会话控制与信箱

`session_start` 和 `session_terminals` 需要同一 Home 的桌面应用运行。新建时用 `cwd` 指定项目目录。启动时传入运行工具 `tool` 和运行参数，返回终端 ID，实际 NoEnding Session 需等待原生身份绑定。

在内嵌终端可用 `ne session identity` 查询绑定的 `data.session_id`。外部会话可用宿主原生 ID 调用 `session_resolve` 查找会话记录。信箱使用经过桌面授权的连接。

普通会话和智能体档案会话使用相同的信箱校验。须保持同一 Home 的桌面端运行。查阅、标记和等待仅作用于已验证会话自己的信箱。

| 工具 | 参数与语义 |
| --- | --- |
| `mailbox_list` | `{session,state?:"unread"|"read"|"all",cursor?,limit?}`，分页读取，不自动标记 |
| `mailbox_read` | `{session,message_id}`，返回正文、发件会话、服务端时间、read_at 和 revision |
| `mailbox_send` | `{session,message}`，NoEnding 按验证结果填写发件人。成功表示持久化 |
| `mailbox_mark` | `{session,message_id,revision,state:"read"|"unread"}`，只能标记自己的信箱 |
| `mailbox_wait` | `{session,timeout_seconds?,limit?}`，无未读时服务端持续等待，不返回周期空结果；有未读立即返回 `status=messages`（与 mailbox_list 未读分页同构），可选时限到期返回 `status=timeout`，取消、断连或会话删除及时结束。返回时重新验证身份，已读状态由显式标记操作修改。宿主工具有超时时可用 `timeout_seconds` 对齐 |

`sender_session_id=null` 表示用户通过界面发信，其余值是 NoEnding 记录的已验证发件会话 ID。写入回执按已验证会话隔离。

读取不自动已读，标记使用实际读取到的版本，冲突后重读。会话不能给自己发信，按后端实际采用的发件身份判断；用户界面发信不受此限制。收件会话可用 `mailbox_read` 查询当前查阅状态。发送成功、已读与任务完成彼此独立。写请求复用 request_id；发送／标记回执不保存另一份正文。

新信到达时，桌面可继续没有运行终端且支持 TUI 的收件会话。已有终端开启自动托管后，来信提醒和指令在空闲、上一轮完成或状态未知时排队提交。工作中或等待授权时暂缓来信提醒，失败或中断时解除托管。插队由用户在桌面上点击「提醒查信」触发。详见 [CLI 指南](cli.md#会话信箱)及 [NoEnding Skill 的信箱参考](../../src-tauri/skills/noending/references/mailbox.md)。

### 外部 Codex 会话发信

macOS 可在「设置 → Codex 连接器发信授权」开启「启用 Codex 桌面自动发信」。NoEnding 配置本地 MCP 后，从会话的「在桌面应用中继续」启动原生 ChatGPT。首次发信时，NoEnding 将启动凭证绑定到实际的 Codex 后台进程。这个后台后续启动的连接器会自动登记各自的签名密钥。每次发信仍用 Codex 宿主提供的 `threadId` 识别发件会话。NoEnding 重启后可以恢复同一个仍在运行的后台的授权。

如果 ChatGPT 复用启用前已运行的后台，NoEnding 会照常打开会话，并等待下次可信启动。连接器退出只结束该连接器的登记；后台退出或关闭开关会撤销该后台的自动发信授权。查阅和标记仍使用会话授权。

打开 ChatGPT 期间，NoEnding 暂停其他 ChatGPT 桌面打开操作，直到 macOS 确认打开成功或报告失败。失败后可重试，NoEnding 会清理这次未使用的启动凭证。ChatGPT 已运行时，继续其他会话会复用它。

同一 NoEnding Home 的桌面应用须保持运行。先把外部 Codex 会话的历史同步进 NoEnding。打开对应会话，在「信箱」里点「外部信箱授权」。复制 MCP 配置，添加到 Codex 的 `config.toml`，让 Codex 加载 `noending_mailbox`。此连接只提供外部信箱和身份工具，也可以与通用 `noending` MCP 并列配置。

1. 在要授权的 Codex 会话里调用 `external_session_pair {}`。工具从宿主的调用元数据读取当前线程，返回 NoEnding 会话 ID 和配对码。
2. 在 NoEnding 中打开同一条会话，把配对码填入「外部信箱授权」并确认。配对码有效期为 5 分钟。确认后，只要当前连接器和桌面应用持续运行，授权就一直有效。任一方退出后需重新配对，也可以在同一入口撤销授权。
3. 发信用 `mailbox_send {session,message,request_id?}`，其中 `session` 是收件会话的 NoEnding ID。配对返回的会话 ID 用于查阅和标记自己的信箱。`agent_self` 可核对智能体档案的公开身份，`request_get` 可查本会话的写入回执。

连接器在内存中生成签名密钥，并持有本机的文件锁。连接器退出或崩溃时，操作系统自动释放锁。桌面会定期清理已断开的授权，每次请求也会检查锁并校验会话、签名和请求序号。配对信任本机 Codex 宿主与它启动的 MCP 进程。普通 MCP 的 `session_resolve` 仍可用来查找会话 ID。外部配对暂只适配提供 `threadId` 元数据的 Codex 宿主。

如果只需要发信，可以在一条已同步的 Codex 会话中调用 `external_connector_pair {}`，到「设置」的「Codex 连接器发信授权」输入配对码。此后，这个连接器服务的 Codex 会话都可以发信，NoEnding 每次仍用宿主提供的 `threadId` 查找实际发件会话。查阅和标记信箱仍走会话授权。可以在设置中撤销连接器发信权限，也可以从会话详情撤销某条会话的权限。连接器或 NoEnding 退出后，授权失效。

### 智能体身份

`agent_create` 按用户要求在当前 Home 创建智能体，仅需 `name`。可传入性格 `soul_md` 和最多 200 字的公开介绍 `intro`。返回公开 ID 和名称。

`agent_list` 返回同一 Home 内未归档智能体的 `id` 和 `name`，可按名称片段匹配，忽略大小写，重名的匹配结果都会返回。`agent_get` 按 ID 返回公开名片，字段是 `id`、`name` 和来自 `INTRO.md` 的 `intro`。未绑定的 MCP 可以查名录和名片。`agent_self` 只返回当前凭证对应智能体的公开 `id` 和 `name`。从已登记智能体档案启动的内嵌终端可以在会话待绑定期间核对身份。私有档案和团队任命从本地文件读取，具体位置见[智能体档案、团队与职位](agent-roles.md)。

| 工具 | 参数 |
| --- | --- |
| `agent_create` | `{name,soul_md?,intro?,request_id?}` |
| `agent_list` | `{name?}` |
| `agent_get` | `{id}` |
| `agent_self` | `{}` |

受信宿主从 NoEnding 内嵌终端启动 stdio MCP，并继承 `NOENDING_TERMINAL_ID` 和 `NOENDING_SESSION_ACCESS`。凭证在内嵌终端启动时签发，在终端运行期间持续有效。终端退出或关闭时凭证失效，重新启动终端会签发新凭证。MCP 会记住已验证的智能体身份和已绑定的会话，终端切换身份时需要重连。同一会话内使用原请求编号重试或查询回执。在桌面端的智能体详情点击「新建会话」可从预选的档案目录启动内嵌会话，也可在这里改名和归档。

`agent_self` 和智能体档案会话的信箱在每次请求时重新验证凭证。收发信使用[会话信箱](#会话控制与信箱)。通用历史查询仍使用本地 Home 的访问边界。原生运行工具的文件访问由操作系统和启动权限决定。

### 当前会话自行提取摘要

事项定位优先使用稳定 ID。CLI 在现有 `--item NUMBER` 的位置改传 `--item-id ITEM_ID`，MCP 在 `item` 的位置改传 `item_id`，两者不能同时提供。读取单个摘要事项需要当前摘要 `revision`。序号仍只属于对应摘要版本。摘要查询返回事项 ID。提取延续事项保留原有 ID，新事项由 NoEnding 分配 ID。ID 不代替并发版本检查，已删除或被合并掉的 ID 不再有效。

桌面摘要委托的最终 `summary_submit` 须同时传入来信中的 `delegation`（委托编号）和 `from_session`（收件会话 ID）。项目的子会话提交省略这两个字段。原摘要卡根据最终回执显示保存结果或失败原因。

`summary_context {kind,id,mode}` 返回固定范围、输入名称、提取要求和 `context_id`。用 `summary_input {context_id,input,cursor,limit}` 分页读到结束。随后调用 `summary_submit {context_id,session_id?,reply,results,request_id}` 提交单个目标。项目提取按 `pending_sessions` 逐个处理并传入 `session_id`。待处理清单为空后读取项目汇总输入，提交项目摘要时省略 `session_id`。两个入口共享覆盖与版本校验，已保存的会话摘要可跨轮次复用。

提取期间新增消息留待下次处理。上下文有效期 24 小时，冲突或过期需重新查询。详见[摘要提交协议](../../src-tauri/skills/noending/references/extraction-protocol.md)。

摘要接口的 `kind=task` 表示任务的协作摘要，材料来自协作室消息，跨运行延续，不更新成员会话摘要或已读位置。它和会话摘要使用单目标 reply；项目摘要保留项目范围内的批量提取协议，独立于协作摘要且主要供用户阅读。
