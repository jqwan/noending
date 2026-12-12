# 工作区互联实机验收

这项手动测试创建临时工作区和合成历史，调用两端的 Pi 离线 RPC 及本次编译的 `ne`。验收覆盖 Tailscale 私有 HTTPS、配对、共享、按地址收发、同请求重试、已读回执和来信唤醒资格。身份校验服务使用测试替身。生产终端身份上报、自动托管和收到来信后的实际冷启动另行验证。

## 准备

- 邀请端需要已配置的 Tailscale 私有 HTTPS，指向 `127.0.0.1:17863`。测试时端口必须空闲。加入端需在同一私网中，Windows 的 Pi 还需要 Git Bash。
- 两端分别在 `src-tauri` 下运行 `cargo build --locked --bin ne`，再用 `cargo test --locked --lib pi_mail_over_private_https --no-run` 准备测试。将环境变量 `NE_TEST_NE` 指向这次编译的 `ne` 或 `ne.exe`，`NE_TEST_PI` 指向本机 Pi 可执行文件，均使用绝对路径。
- 两端运行同一条命令 `cargo test --locked --lib pi_mail_over_private_https -- --ignored --nocapture`。先按下面的步骤设置角色。请勿将邀请码写入仓库、聊天或命令行。

## 两台电脑

1. 加入端设置 `NE_TEST_LINK_ROLE=join`，将 `NE_TEST_INVITE_FILE` 设为私有目录下尚不存在的邀请文件路径。开始测试，看到 `Waiting for a dedicated invitation file` 后通知邀请端。
2. 邀请端设置 `NE_TEST_LINK_ROLE=invite`，将 `NE_TEST_INVITE_FILE` 设为私有目录下尚不存在的 `invite.txt`。运行测试后，将生成的文件通过双方认可的私密方式传给加入端，保存在上一步的路径。邀请有效期五分钟。
3. 比较两端日志里的六位验证码。确认完全一致后，在邀请端同一目录新建 `invite.confirm`，只写入这六位数字。号码不符时终止测试，废弃邀请。
4. 确认两端各运行一项、分别输出 `HOST PASS` 和 `JOIN PASS` 并正常退出。对照两个方向的消息编号，检查各收一封、双方均标为已读。清理本次临时邀请文件与确认文件。超时或启动失败时保留失败结果，用新邀请重新测试。

## 单机预检

仅在邀请端设置 `NE_TEST_LINK_ROLE=self` 并运行同一测试命令。测试通过现有 Tailscale 私有 HTTPS 连接本机两个独立工作区，自动核对验证码。结果仅代表单机路径。
