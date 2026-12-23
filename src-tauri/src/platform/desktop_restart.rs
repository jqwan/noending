use crate::{
    error::{other, Result},
    external_session::ExternalHost,
};
#[cfg(windows)]
use std::time::Duration;
#[cfg(any(windows, test))]
use tokio::sync::oneshot;
use tokio::sync::MutexGuard;

impl ExternalHost {
    pub(crate) fn app_name(self) -> &'static str {
        match self {
            #[cfg(target_os = "macos")]
            Self::ClaudeCode => "Claude Code",
            Self::Codex => "ChatGPT",
            Self::Dsh => "DeepSeek Harness",
            Self::ZCode => "ZCode",
            #[cfg(windows)]
            Self::QoderWindows => "Qoder",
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
        #[cfg(target_os = "macos")]
        ExternalHost::ClaudeCode => return Err(other("Claude Code 仅支持终端接入")),
        ExternalHost::Codex => &CODEX,
        ExternalHost::Dsh => &DSH,
        ExternalHost::ZCode => &ZCODE,
        #[cfg(windows)]
        ExternalHost::QoderWindows => &QODER,
        ExternalHost::QoderCn => &QODER,
        ExternalHost::Antigravity => &ANTIGRAVITY,
        ExternalHost::WorkBuddy => &WORKBUDDY,
    };
    opening
        .try_lock()
        .map_err(|_| other(format!("{} 正在打开，请等待这次打开完成", host.app_name())))
}

#[cfg(windows)]
#[derive(Debug, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum RestartChoice {
    Continue,
    Restart,
    Cancel,
}

#[cfg(windows)]
pub(crate) async fn confirm_restart(
    host: ExternalHost,
    window: &tauri::WebviewWindow,
    prompts: &tauri::ipc::Channel<serde_json::Value>,
) -> RestartChoice {
    use tauri::Listener;

    // Scope the reply to this invocation and webview while retaining the verified app instance.
    let event = format!("desktop-restart-{}", uuid::Uuid::new_v4());
    let (answer, choice) = oneshot::channel();
    let listener = window.once(event.clone(), move |reply| {
        let _ = answer.send(serde_json::from_str(reply.payload()).unwrap_or(RestartChoice::Cancel));
    });
    let prompt = serde_json::json!({ "event": event, "appName": host.app_name() });
    let result = if prompts.send(prompt).is_ok() {
        // A reloaded or closed webview may never answer. Release its pending open.
        tokio::time::timeout(Duration::from_secs(600), choice)
            .await
            .ok()
            .and_then(|reply| reply.ok())
    } else {
        None
    };
    window.unlisten(listener);
    result.unwrap_or(RestartChoice::Cancel)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn rejects_concurrent_desktop_opens_until_the_system_reports_a_result() {
        for result in [Ok(()), Err(other("fixture: launch failed"))] {
            let (complete_open, opened) = oneshot::channel();
            let (started, opening) = oneshot::channel();
            let successful = result.is_ok();
            let first = tokio::spawn(async move {
                let _guard = begin_open(ExternalHost::Codex).unwrap();
                started.send(()).unwrap();
                opened.await.unwrap()
            });
            opening.await.unwrap();
            assert!(begin_open(ExternalHost::Codex).is_err());
            assert!(begin_open(ExternalHost::Dsh).is_ok());
            complete_open.send(result).unwrap();
            assert_eq!(first.await.unwrap().is_ok(), successful);
            assert!(begin_open(ExternalHost::Codex).is_ok());
        }
    }
}
