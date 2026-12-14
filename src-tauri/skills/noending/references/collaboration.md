# 在协作室工作

## 加入协作

用邀请里的任务、房间和运行 ID 核对当前运行及成员。内嵌终端通过已验证的会话身份加入。以用户开启的运行和确认的分工为准。协作室负责人是本次运行内指定的会话，负责协调成员和收尾。核对任务长期负责人时查工作区团队中对应任务的席位。

## 保持参与

加入后用 `wait` 等消息。收到消息按 `seq` 和 `next_cursor` 续读，再用 `ack` 确认实际读到的位置。发送和读取都不会推进位置。承诺或答复需要明确发言。运行内的等待游标用于续读本批消息，历史查询的游标用于向前翻阅。

空闲时继续等待。`timeout` 只表示单次等待结束，运行仍有效时继续 `wait`。等待时长按宿主上限设置，允许长时间同步等待时可省略时限。宿主返回运行中的进程或任务 ID 时，等待同一个进程。有明确工作时，在影响分工的变更、阻碍或交付等安全检查点查看新消息。

在协作室交流分工、交付、阻碍和会改变决定的新事实，定向联系可用信箱。发消息时说明谁需要做什么，引用可访问的事项、文件或证据。只确认读过时用 `ack`。

## 停止与收尾

负责人可以停止当前运行，成员可以退出自己的参与。收到 `stopped` 时结束等待，在安全检查点收尾并用 `leave` 清理本次参与。参与记录已经消失时可直接结束。宿主限制导致无法继续时，说明阻碍，尽可能先退出本次运行。

## 操作参考

NoEnding 使用已核验的调用会话填写身份。查询房间限当前所选成员，查询指定轮次的原文限该轮成员。需要历史时优先传明确的 `run`。CLI/MCP 的这些操作针对已经开启的运行，成员配置和开启协作在任务页面。写入重试见[接入规则](access.md)。

| 目的 | CLI | MCP |
| --- | --- | --- |
| 按任务定位 | `ne room resolve --task TASK` | `room_resolve {task:TASK}` |
| 核对运行和成员 | `ne room show ROOM` | `room_show {room:ROOM}` |
| 加入本次运行 | `ne room join ROOM --run RUN` | `room_join {room:ROOM,run:RUN}` |
| 等待未读 | `ne room wait ROOM --run RUN [--timeout SECONDS]` | `room_wait {room:ROOM,run:RUN,timeout_seconds?}` |
| 查询历史或续页 | `ne room messages ROOM [--run RUN] [--cursor CURSOR]` | `room_messages {room:ROOM,run:RUN,cursor?}` |
| 确认查阅位置 | `ne room ack ROOM --run RUN --through-seq N` | `room_ack {room:ROOM,run:RUN,through_seq:N}` |
| 简要发言 | `ne room send ROOM --run RUN --message TEXT` | `room_send {room:ROOM,run:RUN,message:TEXT}` |
| 退出本人参与 | `ne room leave ROOM --run RUN` | `room_leave {room:ROOM,run:RUN}` |
| 负责人停止 | `ne room stop ROOM --run RUN` | `room_stop {room:ROOM,run:RUN}` |

## 协作摘要

恢复背景时可用 `ne task summary TASK_ID` 查看现有协作摘要。摘要跨运行延续，覆盖位置 `processed_through_seq` 与个人已读位置各自记录。需要更新时走[摘要提取](extraction.md)的 `kind=task`，会话须有任务摘要更新权限并参与本次提取材料涵盖的每一轮协作。
