# 执行派工

`inbox_receive` 返回 `type=assignment` 即已接单，不另建任务。按 `body` 执行，沿用本轮 `dispatch_id`。送验前查收追加和答复。

## 开发目录

信中有 `worktree` 时，先切到 `worktree.path`，核对 `branch` 和 `base_commit`。本轮及补做仅在指定目录修改、测试和按授权提交。目录缺失或归属不符时求助，勿退回主目录。

本机隔离事项送验前只暂存本轮成果。共享目录由负责人统一暂存。送验时说明分支和改动。

## 报告

用 `workspace_write` 调 `task_report`，按需要选择 `action`。

- `progress` 写一行进展，最多 500 字，覆盖旧值。
- `help` 写清疑问或阻碍，以及需负责人决定的事。超出授权或风险未明时暂停相关步骤，继续其余工作。求助不能替代必要审批。
- `submit` 简述结果、验证和未验项，按需附证据。送验后本轮锁定，补充说明用普通 `mailbox_send`，补做等负责人打回。

```json
{"name":"task_report","arguments":{"dispatch_id":"本轮ID","action":"submit","message":"已修复排序，重连测试通过。Windows 未测。"},"request_id":"report-1"}
```

求助和送验各限 64 KiB。新报告换号。求助或送验结果不明先用 `request_get {id}` 查回执，重试用原号原参。
