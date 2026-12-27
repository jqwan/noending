#[derive(Debug, thiserror::Error)]
pub enum AppError {
    #[error("db: {0}")]
    Db(#[from] rusqlite::Error),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("json: {0}")]
    Json(#[from] serde_json::Error),
    #[error("{0}")]
    Other(String),
    #[error("终端正在等待首次会话核验。请先在原终端手动发送一条消息，完成核验后再试。")]
    TerminalAwaitingIdentity,
    #[error("请先在本机 NoEnding 打开此目录的内嵌终端并确认信任。")]
    DirectoryConfirmationRequired,
    #[error("运行工具明确拒绝信任该工作目录")]
    DirectoryRefused,
    #[error("{0}")]
    DirectoryUnavailable(String),
    #[error("隔离工作树不可用：{0}")]
    WorktreeUnavailable(String),
    #[error("派工模型已不可用")]
    DispatchModelChanged,
    #[error("{0}")]
    ToolUnavailable(String),
    #[error("{0}")]
    ToolConfiguration(String),
    /// Ownership changed before spawn or input. Rediscovery is safe.
    #[error("{0}")]
    SessionOccupied(&'static str),
    /// A process was created with an initial message before launch setup failed.
    /// Its prompt may already have been consumed, so callers must not retry it.
    #[error("{0}")]
    AgentLaunchUncertain(String),
}

impl serde::Serialize for AppError {
    fn serialize<S: serde::Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        s.serialize_str(&self.to_string())
    }
}

pub type Result<T> = std::result::Result<T, AppError>;

pub fn other<T: std::fmt::Display>(msg: T) -> AppError {
    AppError::Other(msg.to_string())
}
