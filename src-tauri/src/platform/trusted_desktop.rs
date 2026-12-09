//! Launch a trusted native desktop app with a one-time environment value.
//! Only the official signed bundle receives the value. Launch Services may
//! activate a running instance, in which case its environment is unchanged.
use crate::{
    error::{other, Result},
    external_session::ExternalHost,
    workspace::home::NoEndingHome,
};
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

impl ExternalHost {
    fn bundle_id(self) -> &'static str {
        match self {
            Self::Codex => "com.openai.codex",
            Self::Dsh => "com.deepseek.dsh",
            Self::ZCode => "dev.zcode.app",
            Self::QoderCn => "com.qodercn.app",
            Self::Antigravity => "com.google.antigravity",
            Self::WorkBuddy => "com.tencent.workbuddy.mac",
        }
    }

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

    pub(crate) fn prepare_mailbox_config(self, home: &NoEndingHome) -> Result<()> {
        match self {
            Self::Codex => crate::external_session::trusted_launch::prepare_codex_config(home),
            Self::Dsh => crate::external_session::dsh_desktop::prepare_config(),
            _ => return Err(other("此应用使用原生桌面启动核验")),
        }
        .map_err(|error| other(error.message))
    }

    fn signing_team(self) -> &'static str {
        match self {
            Self::Codex => "2DC432GLL2",
            Self::Dsh => "NAN929V4UM",
            Self::ZCode => "8A5X4JJ39T",
            Self::QoderCn => "9DFNGU9AK5",
            Self::Antigravity => "EQHXZ8M8AV",
            Self::WorkBuddy => "FN2V63AD2J",
        }
    }

    fn launch_environment(
        self,
        home: &NoEndingHome,
    ) -> Result<(&'static str, Vec<(&'static str, String)>)> {
        let mut variables = Vec::new();
        let key = match self {
            Self::Codex => {
                if let Ok(path) = std::env::var("CODEX_HOME") {
                    if !path.is_empty() {
                        variables.push(("CODEX_HOME", path));
                    }
                }
                crate::external_session::trusted_launch::LAUNCH_KEY_ENV
            }
            Self::Dsh => {
                let dsh_home = crate::external_session::dsh_desktop::runtime_home()
                    .map_err(|error| other(error.message))?;
                variables.push(("DSH_HOME", dsh_home.to_string_lossy().into_owned()));
                variables.push((
                    "DSH_NOENDING_EXECUTABLE",
                    crate::cli::executable()?.to_string_lossy().into_owned(),
                ));
                variables.push(("DSH_NOENDING_HOME", home.root_str()));
                "DSH_NOENDING_LAUNCH_KEY"
            }
            _ => return Err(other("此应用使用原生桌面启动核验")),
        };
        Ok((key, variables))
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

fn is_running(host: ExternalHost) -> bool {
    NSRunningApplication::runningApplicationsWithBundleIdentifier(&NSString::from_str(
        host.bundle_id(),
    ))
    .iter()
    .any(|app| !app.isTerminated())
}

fn sole_running_application(host: ExternalHost) -> Option<Retained<NSRunningApplication>> {
    let apps = NSRunningApplication::runningApplicationsWithBundleIdentifier(&NSString::from_str(
        host.bundle_id(),
    ));
    let mut running = apps.iter().filter(|app| !app.isTerminated());
    let application = running.next()?;
    running.next().is_none().then_some(application)
}

pub(crate) fn restart_candidate(
    host: ExternalHost,
    uri: &str,
) -> Result<Option<Retained<NSRunningApplication>>> {
    let Some(running) = sole_running_application(host) else {
        return Ok(None);
    };
    let destination =
        NSURL::URLWithString(&NSString::from_str(uri)).ok_or_else(|| other("桌面会话地址无效"))?;
    let application = application_for(host, &destination)?;
    if running.bundleURL().as_ref() == Some(&application)
        && verify_signature(host, &application).is_ok()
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

const CONTINUE_OPEN: &str = "继续打开";

impl RestartChoice {
    fn from_result(result: tauri_plugin_dialog::MessageDialogResult, restart_label: &str) -> Self {
        use tauri_plugin_dialog::MessageDialogResult::Custom;
        match result {
            Custom(label) if label == CONTINUE_OPEN => Self::Continue,
            Custom(label) if label == restart_label => Self::Restart,
            _ => Self::Cancel,
        }
    }
}

pub(crate) async fn confirm_restart(
    host: ExternalHost,
    window: &tauri::WebviewWindow,
) -> RestartChoice {
    use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};

    let (answer, choice) = tokio::sync::oneshot::channel();
    let app_name = host.app_name();
    let restart_label = format!("重启 {app_name} 并授权");
    window.dialog()
        .message(format!("正在运行的 {app_name} 尚未获得 NoEnding 会话授权。你可以继续打开，或重启应用来建立授权。重启可能中断正在进行的对话。"))
        .title(format!("{app_name} 尚未获得会话授权"))
        .kind(MessageDialogKind::Warning)
        .parent(window)
        .buttons(MessageDialogButtons::YesNoCancelCustom(
            CONTINUE_OPEN.into(),
            restart_label.clone(),
            "取消".into(),
        ))
        .show_with_result(move |result| {
            let _ = answer.send(RestartChoice::from_result(result, &restart_label));
        });
    choice.await.unwrap_or(RestartChoice::Cancel)
}

/// Only quit the exact instance presented in the confirmation. If it has
/// since exited or another instance appeared, leave the current apps alone.
pub(crate) async fn quit_if_current(
    host: ExternalHost,
    expected: &NSRunningApplication,
) -> Result<()> {
    let Some(current) = sole_running_application(host) else {
        return Ok(());
    };
    if expected.isTerminated() || expected != &*current {
        return Ok(());
    }
    if !expected.terminate() && !expected.isTerminated() {
        return Err(other(format!(
            "无法退出 {}，请检查它是否正在等待你的确认",
            host.app_name()
        )));
    }
    tokio::time::timeout(Duration::from_secs(15), async {
        while !expected.isTerminated() {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .map_err(|_| {
        other(format!(
            "{} 尚未退出。请检查应用窗口后重试",
            host.app_name()
        ))
    })
}

fn application_for(host: ExternalHost, destination: &NSURL) -> Result<Retained<NSURL>> {
    NSWorkspace::sharedWorkspace()
        .URLForApplicationToOpenURL(destination)
        .ok_or_else(|| other(format!("找不到 {} 桌面应用", host.app_name())))
}

pub(crate) fn open(
    host: ExternalHost,
    uri: &str,
    home: &NoEndingHome,
    issue_if_cold: Option<impl FnOnce() -> Result<Option<String>>>,
) -> Result<(Option<String>, oneshot::Receiver<Result<i32>>)> {
    let workspace = NSWorkspace::sharedWorkspace();
    let destination =
        NSURL::URLWithString(&NSString::from_str(uri)).ok_or_else(|| other("桌面会话地址无效"))?;
    let application = application_for(host, &destination)?;
    let configuration = NSWorkspaceOpenConfiguration::configuration();
    configuration.setCreatesNewApplicationInstance(false);
    let mut key = None;
    if let Some(issue) = issue_if_cold.filter(|_| !is_running(host)) {
        verify_signature(host, &application)?;
        // The app may have been started outside NoEnding during verification.
        if !is_running(host) {
            let (key_name, mut environment) = host.launch_environment(home)?;
            host.prepare_mailbox_config(home)?;
            key = issue()?;
            if let Some(key) = &key {
                environment.push((key_name, key.clone()));
                let (names, values): (Vec<_>, Vec<_>) = environment
                    .iter()
                    .map(|(name, value)| (NSString::from_str(name), NSString::from_str(value)))
                    .unzip();
                configuration.setEnvironment(&NSDictionary::from_slices(
                    &names.iter().map(|name| &**name).collect::<Vec<_>>(),
                    &values.iter().map(|value| &**value).collect::<Vec<_>>(),
                ));
            }
        }
    }

    let (completed, result) = oneshot::channel();
    let completed = Mutex::new(Some(completed));
    let callback = RcBlock::new(move |app: *mut NSRunningApplication, error: *mut NSError| {
        let result = match (unsafe { error.as_ref() }, unsafe { app.as_ref() }) {
            (Some(error), _) => Err(other(error.localizedDescription().to_string())),
            (None, Some(app)) => Ok(app.processIdentifier()),
            (None, None) => Err(other(format!("macOS 未能打开 {}", host.app_name()))),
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

fn application_path(application: &NSURL) -> &Path {
    let path = unsafe { CStr::from_ptr(application.fileSystemRepresentation().as_ptr()) };
    Path::new(std::ffi::OsStr::from_bytes(path.to_bytes()))
}

fn verify_signature(host: ExternalHost, application: &NSURL) -> Result<()> {
    let path = application_path(application);
    let requirement = format!(
        "=anchor apple generic and identifier \"{}\" and certificate leaf[subject.OU] = \"{}\"",
        host.bundle_id(),
        host.signing_team()
    );
    let signed = Command::new("/usr/bin/codesign")
        .args(["--verify", "--strict", "-R"])
        .arg(requirement)
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?;
    if !signed.success() {
        return Err(other(format!(
            "不能确认 {} 桌面应用的签名",
            host.app_name()
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_explicit_restart_button_allows_quitting_chatgpt() {
        use tauri_plugin_dialog::MessageDialogResult;
        let restart_label = "重启 ChatGPT 并授权";

        assert_eq!(
            RestartChoice::from_result(
                MessageDialogResult::Custom(CONTINUE_OPEN.into()),
                restart_label
            ),
            RestartChoice::Continue
        );
        assert_eq!(
            RestartChoice::from_result(
                MessageDialogResult::Custom(restart_label.into()),
                restart_label
            ),
            RestartChoice::Restart
        );
        for dismissed in [
            MessageDialogResult::Cancel,
            MessageDialogResult::Yes,
            MessageDialogResult::No,
            MessageDialogResult::Custom("取消".into()),
        ] {
            assert_eq!(
                RestartChoice::from_result(dismissed, restart_label),
                RestartChoice::Cancel
            );
        }
    }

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
