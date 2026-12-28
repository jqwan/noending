//! Only fixed, non-sensitive causes may appear in shared task data or mail.
//! Raw launch diagnostics can contain paths, arguments and private text.
use crate::error::AppError;

pub(crate) const WORKTREE: &str = "隔离工作树准备失败";
pub(super) const EXIT: &str = "执行终端已退出";
pub(super) const FAILED: &str = "执行中断";
pub(super) const WAIT: &str = "执行会话等待确认";
pub(super) const STALE: &str = "长时间未观察到进展";
pub(super) const AUTH: &str = "模型服务认证失败";
pub(super) const NETWORK: &str = "模型服务连接异常";
pub(super) const LIMIT: &str = "模型限流";
pub(super) const OFFLINE: &str = "对端暂时离线";
const TRUST: &str = "工作目录未受信任";
const REFUSED: &str = "运行工具拒绝信任工作目录";
const DIRECTORY: &str = "项目工作目录不可用";
pub(super) const MODEL_DISABLED: &str = "没有符合派工设置的模型";
pub(super) const NO_TOOLS: &str = "自动派工未勾选任何工具";
pub(super) const NOT_ALLOWED: &str = "指定工具未参与自动派工";
pub(super) const TOOL: &str = "运行工具不可用";
pub(super) const CONFIG: &str = "运行工具配置不可用";

/// Map typed launch errors to public causes without exposing diagnostics.
pub(crate) fn common(error: &AppError) -> Option<&'static str> {
    Some(match error {
        AppError::DirectoryConfirmationRequired => TRUST,
        AppError::DirectoryRefused => REFUSED,
        AppError::DirectoryUnavailable(_) => DIRECTORY,
        AppError::ToolUnavailable(_) => TOOL,
        AppError::ToolConfiguration(_) => CONFIG,
        _ => return None,
    })
}

pub(crate) fn public(issue: &str) -> &str {
    match issue {
        ""
        | WORKTREE
        | EXIT
        | FAILED
        | WAIT
        | STALE
        | AUTH
        | NETWORK
        | LIMIT
        | OFFLINE
        | TRUST
        | REFUSED
        | DIRECTORY
        | MODEL_DISABLED
        | NO_TOOLS
        | NOT_ALLOWED
        | TOOL
        | CONFIG
        | "暂无可用会话"
        | "进程退出"
        | "长时间未反馈"
        | "工具不可用"
        | "新建会话失败，未绑定接收方"
        | "没有可用的工具或安全项目目录"
        | "无法向候选会话安全投递"
        | "会话启动失败"
        | "会话已被占用"
        | "未收到送达确认"
        | "终端写入结果不明"
        | "原终端未就绪"
        | "无法核实新会话身份"
        | "无法向会话提交指令"
        | "对端未能投递"
        | "两分钟内未收到送达确认"
        | "上次写入中断"
        | "无提示续接已退出，确认未写入"
        | "会话不支持终端续接" => issue,
        _ => "派工异常",
    }
}

pub(crate) fn cause<'a>(delivery: &str, issue: &'a str, reason: &'a str) -> &'a str {
    if !issue.is_empty() && public(issue) != "派工异常" {
        return issue;
    }
    match delivery {
        "failed" | "uncertain" if !reason.is_empty() && public(reason) != "派工异常" => reason,
        "uncertain" => "未收到送达确认",
        "failed" => "无法向会话提交指令",
        _ => public(issue),
    }
}
