//! Launch the native Codex desktop app with a one-time environment value.
//! Only the official signed bundle receives the value. Launch Services may
//! activate a running instance, in which case its environment is unchanged.
use crate::error::{other, Result};
use block2::RcBlock;
use objc2::rc::Retained;
use objc2_app_kit::{NSRunningApplication, NSWorkspace, NSWorkspaceOpenConfiguration};
use objc2_foundation::{NSArray, NSDictionary, NSError, NSString, NSURL};
use std::{
    ffi::CStr,
    os::unix::ffi::OsStrExt,
    path::Path,
    process::{Command, Stdio},
    sync::Mutex,
    time::Duration,
};
use tokio::sync::{oneshot, MutexGuard};

const BUNDLE_ID: &str = "com.openai.codex";
const REQUIREMENT: &str =
    "anchor apple generic and identifier \"com.openai.codex\" and certificate leaf[subject.OU] = \"2DC432GLL2\"";

pub(crate) fn begin_open() -> Result<MutexGuard<'static, ()>> {
    static OPENING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    OPENING
        .try_lock()
        .map_err(|_| other("ChatGPT 正在打开，请等待这次打开完成"))
}

fn is_running() -> bool {
    NSRunningApplication::runningApplicationsWithBundleIdentifier(&NSString::from_str(BUNDLE_ID))
        .iter()
        .any(|app| !app.isTerminated())
}

fn sole_running_application() -> Option<Retained<NSRunningApplication>> {
    let apps = NSRunningApplication::runningApplicationsWithBundleIdentifier(&NSString::from_str(
        BUNDLE_ID,
    ));
    let mut running = apps.iter().filter(|app| !app.isTerminated());
    let application = running.next()?;
    running.next().is_none().then_some(application)
}

pub(crate) fn restart_candidate(uri: &str) -> Result<Option<Retained<NSRunningApplication>>> {
    let Some(running) = sole_running_application() else {
        return Ok(None);
    };
    let destination = NSURL::URLWithString(&NSString::from_str(uri))
        .ok_or_else(|| other("Codex 会话地址无效"))?;
    let application = application_for(&destination)?;
    if running.bundleURL().as_ref() == Some(&application)
        && verify_signature(&application).is_ok()
        && !running.isTerminated()
    {
        return Ok(Some(running));
    }
    Ok(None)
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum RestartChoice {
    Continue,
    Restart,
    Cancel,
}

const CONTINUE_CHATGPT: &str = "继续打开";
const RESTART_CHATGPT: &str = "重启 ChatGPT 并授权";

impl From<tauri_plugin_dialog::MessageDialogResult> for RestartChoice {
    fn from(result: tauri_plugin_dialog::MessageDialogResult) -> Self {
        use tauri_plugin_dialog::MessageDialogResult::Custom;
        match result {
            Custom(label) if label == CONTINUE_CHATGPT => Self::Continue,
            Custom(label) if label == RESTART_CHATGPT => Self::Restart,
            _ => Self::Cancel,
        }
    }
}

pub(crate) async fn confirm_restart(window: &tauri::WebviewWindow) -> RestartChoice {
    use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};

    let (answer, choice) = tokio::sync::oneshot::channel();
    window.dialog()
        .message("正在运行的 ChatGPT 尚未获得 NoEnding 会话授权。你可以继续打开会话，或重启 ChatGPT 来建立授权。重启可能中断正在进行的对话。")
        .title("ChatGPT 尚未获得会话授权")
        .kind(MessageDialogKind::Warning)
        .parent(window)
        .buttons(MessageDialogButtons::YesNoCancelCustom(
            CONTINUE_CHATGPT.into(),
            RESTART_CHATGPT.into(),
            "取消".into(),
        ))
        .show_with_result(move |result| {
            let _ = answer.send(RestartChoice::from(result));
        });
    choice.await.unwrap_or(RestartChoice::Cancel)
}

/// Only quit the exact instance presented in the confirmation. If it has
/// since exited or another instance appeared, leave the current apps alone.
pub(crate) async fn quit_if_current(expected: &NSRunningApplication) -> Result<()> {
    let Some(current) = sole_running_application() else {
        return Ok(());
    };
    if expected.isTerminated() || expected != &*current {
        return Ok(());
    }
    if !expected.terminate() && !expected.isTerminated() {
        return Err(other("无法退出 ChatGPT，请检查它是否正在等待你的确认"));
    }
    tokio::time::timeout(Duration::from_secs(15), async {
        while !expected.isTerminated() {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .map_err(|_| other("ChatGPT 尚未退出。请检查 ChatGPT 窗口后重试"))
}

fn application_for(destination: &NSURL) -> Result<Retained<NSURL>> {
    NSWorkspace::sharedWorkspace()
        .URLForApplicationToOpenURL(destination)
        .ok_or_else(|| other("找不到 Codex 桌面应用"))
}

pub(crate) fn open(
    uri: &str,
    issue_if_cold: Option<impl FnOnce() -> Result<Option<String>>>,
) -> Result<(Option<String>, oneshot::Receiver<Result<()>>)> {
    let workspace = NSWorkspace::sharedWorkspace();
    let destination = NSURL::URLWithString(&NSString::from_str(uri))
        .ok_or_else(|| other("Codex 会话地址无效"))?;
    let application = application_for(&destination)?;
    let mut key = None;
    if let Some(issue) = issue_if_cold.filter(|_| !is_running()) {
        verify_signature(&application)?;
        // The app may have been started outside NoEnding during verification.
        if !is_running() {
            key = issue()?;
        }
    }

    let configuration = NSWorkspaceOpenConfiguration::configuration();
    configuration.setCreatesNewApplicationInstance(false);
    if let Some(key) = &key {
        let key_name = NSString::from_str(crate::external_session::trusted_launch::LAUNCH_KEY_ENV);
        let launch_key = NSString::from_str(key);
        let environment = match std::env::var("CODEX_HOME")
            .ok()
            .filter(|home| !home.is_empty())
        {
            Some(home) => NSDictionary::from_slices(
                &[&*key_name, &*NSString::from_str("CODEX_HOME")],
                &[&*launch_key, &*NSString::from_str(&home)],
            ),
            None => NSDictionary::from_slices(&[&*key_name], &[&*launch_key]),
        };
        configuration.setEnvironment(&environment);
    }

    let (completed, result) = oneshot::channel();
    let completed = Mutex::new(Some(completed));
    let callback = RcBlock::new(move |app: *mut NSRunningApplication, error: *mut NSError| {
        let result = match unsafe { error.as_ref() } {
            Some(error) => Err(other(error.localizedDescription().to_string())),
            None if !app.is_null() => Ok(()),
            None => Err(other("macOS 未能打开 ChatGPT")),
        };
        if let Some(completed) = completed.lock().unwrap().take() {
            let _ = completed.send(result);
        }
    });
    workspace.openURLs_withApplicationAtURL_configuration_completionHandler(
        &NSArray::from_slice(&[&*destination]),
        &application,
        &configuration,
        Some(&callback),
    );
    Ok((key, result))
}

fn verify_signature(application: &NSURL) -> Result<()> {
    let path = unsafe { CStr::from_ptr(application.fileSystemRepresentation().as_ptr()) };
    let path = Path::new(std::ffi::OsStr::from_bytes(path.to_bytes()));
    let signed = Command::new("/usr/bin/codesign")
        .args(["--verify", "--strict", "-R"])
        .arg(format!("={REQUIREMENT}"))
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?;
    if !signed.success() {
        return Err(other("不能确认 Codex 桌面应用的签名"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_explicit_restart_button_allows_quitting_chatgpt() {
        use tauri_plugin_dialog::MessageDialogResult;

        assert_eq!(
            RestartChoice::from(MessageDialogResult::Custom(CONTINUE_CHATGPT.into())),
            RestartChoice::Continue
        );
        assert_eq!(
            RestartChoice::from(MessageDialogResult::Custom(RESTART_CHATGPT.into())),
            RestartChoice::Restart
        );
        for dismissed in [
            MessageDialogResult::Cancel,
            MessageDialogResult::Yes,
            MessageDialogResult::No,
            MessageDialogResult::Custom("取消".into()),
        ] {
            assert_eq!(RestartChoice::from(dismissed), RestartChoice::Cancel);
        }
    }

    #[tokio::test]
    async fn rejects_concurrent_desktop_opens_until_the_system_reports_a_result() {
        for result in [Ok(()), Err(other("fixture: launch failed"))] {
            let (complete_open, opened) = oneshot::channel();
            let (started, opening) = oneshot::channel();
            let successful = result.is_ok();
            let first = tokio::spawn(async move {
                let _guard = begin_open().unwrap();
                started.send(()).unwrap();
                opened.await.unwrap()
            });
            opening.await.unwrap();
            assert!(begin_open().is_err());
            complete_open.send(result).unwrap();
            assert_eq!(first.await.unwrap().is_ok(), successful);
            assert!(begin_open().is_ok());
        }
    }
}
