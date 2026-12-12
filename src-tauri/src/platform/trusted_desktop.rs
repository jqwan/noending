//! Serialize rapid clicks for each desktop application. Authorization is checked at call time.
use crate::{
    error::{other, Result},
    external_session::ExternalHost,
};
use tokio::sync::MutexGuard;
impl ExternalHost {
    pub(crate) fn app_name(self) -> &'static str {
        match self {
            Self::Codex => "ChatGPT",
            Self::Dsh => "DeepSeek Harness",
            Self::ZCode => "ZCode",
            Self::QoderCn => "Qoder CN",
            Self::Antigravity => "Antigravity",
            Self::WorkBuddy => "WorkBuddy",
        }
    }
}
pub(crate) fn begin_open(host: ExternalHost) -> Result<MutexGuard<'static, ()>> {
    static CODEX: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    static DSH: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    static ZCODE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    static QODER: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    static ANTIGRAVITY: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    static WORKBUDDY: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let opening = match host {
        ExternalHost::Codex => &CODEX,
        ExternalHost::Dsh => &DSH,
        ExternalHost::ZCode => &ZCODE,
        ExternalHost::QoderCn => &QODER,
        ExternalHost::Antigravity => &ANTIGRAVITY,
        ExternalHost::WorkBuddy => &WORKBUDDY,
    };
    opening
        .try_lock()
        .map_err(|_| other(format!("{} 正在打开，请等待这次打开完成", host.app_name())))
}
