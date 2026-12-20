# 协作室

用户在任务页选成员并开启运行。按邀请核对任务、房间、运行及成员。`room_resolve {task}` 定位，`room_show {room}` 查运行。本轮指定会话负责协调收尾。房间限当前成员，原文限相应轮次成员。

下列操作带 `room,run`。加入、等待、确认、退出限内嵌终端本人。按[调用规则](service.md)处理写入。

1. `room_join` 加入。`room_wait` 等待，按 `seq,next_cursor` 续读，`room_ack` 传 `through_seq` 确认实际读到的位置。收发不自动推进。历史用 `room_messages` 带 `cursor` 向前翻阅，勿混用游标。
2. 空闲且运行有效时继续等待。`timeout` 仅结束单次等待，按宿主限制设 `timeout_seconds`，已有进程则等同一进程。工作中在变更、受阻或交付时查消息。承诺与答复用 `room_send` 传 `message`。
3. 负责人 `room_stop` 停止。收到 `stopped` 时结束等待，安全收尾并 `room_leave` 退出。参与记录已消失可结束。无法继续时说明原因并尽量先退出。

`summary_get {kind:"task",id}` 读跨轮摘要，`processed_through_seq` 与个人已读分开。[更新摘要](extraction.md)另验权限。

管理者可通过[任务空间](task.md)记录 decision，附 room_id 和 message_seq 引用原讨论。只写可在任务范围公开的结论，不复制私密消息。
